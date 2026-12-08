#import "metal_probe.h"
#import <MetalKit/MetalKit.h>
#import <QuartzCore/CAMetalLayer.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdint.h>
#import <string.h>

enum { Slots=2, DrawableCount=3, ModeCount=6, PresentLimit=8, HistBins=256 };
enum { HCallback, HAcquire, HGpu, HPresent, HLatency, HistCount };
typedef struct { uint64_t bins[HistBins+1], count; } TimingHist;
// Fixed 0.5 ms upper-bound buckets through 128 ms, plus overflow.
static void recordTiming(TimingHist *h,double sec) {
    if(!isfinite(sec)||sec<0)return;
    double bucket=ceil(sec*2000.0);
    NSUInteger i=bucket>HistBins?HistBins:(NSUInteger)MAX(0,bucket-1);
    ++h->bins[i];++h->count;
}
static id percentile(TimingHist *h,double p) {
    if(!h->count)return [NSNull null];
    uint64_t rank=(uint64_t)ceil(p*(double)h->count),seen=0;
    for(NSUInteger i=0;i<HistBins;i++){
        seen+=h->bins[i];if(seen>=rank)return @((i+1)*0.5);
    }
    return [NSNull null]; // percentile lies above 128 ms
}
static NSDictionary *histSummary(TimingHist *h) {
    return @{@"count":@(h->count),@"p50_upper_ms":percentile(h,0.50),
      @"p95_upper_ms":percentile(h,0.95),@"p99_upper_ms":percentile(h,0.99),
      @"over_128_ms":@(h->bins[HistBins])};
}
static const NSUInteger Grids[]={8,32,64};
static const NSInteger Rates[]={60,120};
typedef struct {float time,aspect,grid,reserved;} FrameParams;
_Static_assert(sizeof(FrameParams)==16,"MSL uniform layout");
typedef struct {
    uint64_t attempts,submitted,completed,errors,busy,noDrawable,invalidGpu,resizeSkips;
    double cpuSum,cpuMax,acquireSum,acquireMax,gpuSum,gpuMax,intervalSum,intervalMax;
    uint64_t intervals,gpuSamples;
    uint64_t presentTracked,presentUntracked,presentCallbacks,presented,presentZero,presentOutOfOrder,presentInvalidLatency,presentIntervals,presentEpoch;
    double presentLast,presentSum,presentMax,latencySum,latencyMax;
} MetalStats;

@interface PlatinumMetalProbe () <MTKViewDelegate> {
    MetalStats _stats[ModeCount];
    TimingHist _hist[ModeCount][HistCount];
    uint64_t _runEpoch;
    NSUInteger _pendingPresent;
    NSUInteger _freeMask,_mode,_maxInFlight,_resizeCount,_memoryWarnings,_thermalStops;
    double _lastAttempt,_lastUI,_start;
    BOOL _foreground,_requested,_failed,_visible,_closing;
}
@property(nonatomic,strong) MTKView *metalView;
@property(nonatomic,strong) UILabel *status;
@property(nonatomic,strong) id<MTLDevice> device;
@property(nonatomic,strong) id<MTLCommandQueue> queue;
@property(nonatomic,strong) id<MTLRenderPipelineState> pipeline;
@property(nonatomic,strong) id<MTLDepthStencilState> depthState;
@property(nonatomic,strong) id<MTLBuffer> vertices;
@property(nonatomic,strong) id<MTLBuffer> indices;
@property(nonatomic,strong) NSArray<id<MTLBuffer>> *uniforms;
@property(nonatomic,strong) id<MTLTexture> depth;
@property(nonatomic,copy) NSString *commit;
@property(nonatomic,copy) NSString *build;
@property(nonatomic,strong) NSURL *output;
@property(nonatomic,copy) NSString *failure;
@property(nonatomic,copy) NSString *depthMode;
@property(nonatomic,copy) NSString *shaderMode;
@end

@implementation PlatinumMetalProbe
- (instancetype)initWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output {
    if((self=[super initWithNibName:nil bundle:nil])){
        _commit=[commit copy];_build=[build copy];_output=output;
        _freeMask=(1u<<Slots)-1;_mode=0;_start=CACurrentMediaTime();_depthMode=@"none";_shaderMode=@"none";
    }return self;
}
- (BOOL)visible{return _visible;}
- (NSUInteger)inFlight{return Slots-(NSUInteger)__builtin_popcount((unsigned)_freeMask);}
- (UIButton *)button:(NSString *)name action:(SEL)action {
    UIButton *b=[UIButton buttonWithType:UIButtonTypeSystem];[b setTitle:name forState:UIControlStateNormal];
    [b addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
    [b.heightAnchor constraintGreaterThanOrEqualToConstant:44].active=YES;return b;
}
- (void)viewDidLoad {
    [super viewDidLoad];self.view.backgroundColor=UIColor.systemBackgroundColor;
    self.status=[UILabel new];self.status.numberOfLines=0;
    self.status.font=[UIFont monospacedSystemFontOfSize:12 weight:UIFontWeightRegular];
    self.device=MTLCreateSystemDefaultDevice();
    self.metalView=[[MTKView alloc]initWithFrame:CGRectZero device:self.device];
    self.metalView.paused=YES;self.metalView.enableSetNeedsDisplay=NO;self.metalView.preferredFramesPerSecond=60;
    self.metalView.colorPixelFormat=MTLPixelFormatBGRA8Unorm;
    self.metalView.depthStencilPixelFormat=MTLPixelFormatInvalid;
    self.metalView.framebufferOnly=YES;self.metalView.sampleCount=1;
    CAMetalLayer *layer=(CAMetalLayer *)self.metalView.layer;
    layer.maximumDrawableCount=DrawableCount;layer.allowsNextDrawableTimeout=YES;
    self.metalView.delegate=self;
    UIStackView *bar=[[UIStackView alloc]initWithArrangedSubviews:@[
      [self button:@"Run / pause" action:@selector(toggle)],
      [self button:@"Workload" action:@selector(cycle)],
      [self button:@"Export" action:@selector(exportLog)],
      [self button:@"Close" action:@selector(closeProbe)]]];
    bar.distribution=UIStackViewDistributionFillEqually;bar.axis=UILayoutConstraintAxisHorizontal;
    UIStackView *stack=[[UIStackView alloc]initWithArrangedSubviews:@[self.status,bar,self.metalView]];
    stack.axis=UILayoutConstraintAxisVertical;stack.spacing=6;stack.translatesAutoresizingMaskIntoConstraints=NO;
    [self.view addSubview:stack];UILayoutGuide *safe=self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
      [stack.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:8],
      [stack.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-8],
      [stack.topAnchor constraintEqualToAnchor:safe.topAnchor constant:8],
      [stack.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor constant:-8],
      [self.metalView.heightAnchor constraintGreaterThanOrEqualToConstant:80]]];
    [self setupMetal];[self refresh];
}
- (void)setupMetal {
    if(!self.device){[self fail:@"No Metal device"];return;}
    self.queue=[self.device newCommandQueue];self.queue.label=@"Platinum direct queue";
    NSError *error=nil;id<MTLLibrary> library=nil;
    NSURL *compiled=[NSBundle.mainBundle URLForResource:@"platinum" withExtension:@"metallib"];
    if(compiled){library=[self.device newLibraryWithURL:compiled error:&error];self.shaderMode=@"offline_metallib";}
    else{
        NSURL *source=[NSBundle.mainBundle URLForResource:@"platinum" withExtension:@"metal"];
        NSString *msl=source?[NSString stringWithContentsOfURL:source encoding:NSUTF8StringEncoding error:&error]:nil;
        if(msl){MTLCompileOptions *options=[MTLCompileOptions new];library=[self.device newLibraryWithSource:msl options:options error:&error];}
        self.shaderMode=@"runtime_msl_once";
    }
    if(!library||!self.queue){[self fail:error.localizedDescription?:@"Library or queue creation failed"];return;}
    MTLRenderPipelineDescriptor *desc=[MTLRenderPipelineDescriptor new];desc.label=@"Platinum opaque instanced";
    desc.vertexFunction=[library newFunctionWithName:@"platinum_vertex"];
    desc.fragmentFunction=[library newFunctionWithName:@"platinum_fragment"];
    desc.colorAttachments[0].pixelFormat=self.metalView.colorPixelFormat;
    desc.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
    if(!desc.vertexFunction||!desc.fragmentFunction){[self fail:@"Missing native shader entry point"];return;}
    self.pipeline=[self.device newRenderPipelineStateWithDescriptor:desc error:&error];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionLess;ds.depthWriteEnabled=YES;
    self.depthState=[self.device newDepthStencilStateWithDescriptor:ds];
    static const float vertices[8][4]={{-1,-1,-1,1},{1,-1,-1,1},{1,1,-1,1},{-1,1,-1,1},{-1,-1,1,1},{1,-1,1,1},{1,1,1,1},{-1,1,1,1}};
    static const uint16_t indices[36]={0,2,1,0,3,2,4,5,6,4,6,7,0,1,5,0,5,4,3,7,6,3,6,2,0,4,7,0,7,3,1,2,6,1,6,5};
    self.vertices=[self.device newBufferWithBytes:vertices length:sizeof(vertices) options:MTLResourceStorageModeShared];
    self.indices=[self.device newBufferWithBytes:indices length:sizeof(indices) options:MTLResourceStorageModeShared];
    NSMutableArray *buffers=[NSMutableArray arrayWithCapacity:Slots];
    for(NSUInteger i=0;i<Slots;i++){
        id<MTLBuffer> b=[self.device newBufferWithLength:256 options:MTLResourceStorageModeShared];
        if(!b){[self fail:@"Uniform allocation failed"];return;}[buffers addObject:b];
    }self.uniforms=buffers;
    if(!self.pipeline||!self.depthState||!self.vertices||!self.indices){[self fail:error.localizedDescription?:@"GPU setup failed"];return;}
}
- (void)viewDidAppear:(BOOL)animated {
    [super viewDidAppear:animated];_visible=YES;_closing=NO;[self refresh];
}
- (void)viewWillDisappear:(BOOL)animated {
    [super viewWillDisappear:animated];_visible=NO;_requested=NO;[self updateRun];[self exportLog];
}
- (void)setForegroundActive:(BOOL)active {
    _foreground=active;
    if(!active){_requested=NO;[self updateRun];if(self.isViewLoaded)[self exportLog];}
    else if(self.isViewLoaded)[self refresh];
}
- (void)noteMemoryWarning {
    ++_memoryWarnings;_requested=NO;[self updateRun];
    self.depth=nil; // Submitted command buffers retain their own resources.
    if(self.isViewLoaded){[self refresh];[self exportLog];}
}
- (void)fail:(NSString *)message {
    self.failure=message;_failed=YES;_requested=NO;[self updateRun];[self refresh];[self exportLog];
}
- (void)updateRun {
    _lastAttempt=0;++_runEpoch;
    self.metalView.paused=!(_visible&&_foreground&&_requested&&!_failed&&!_closing);
}
- (void)toggle {
    if(_failed||!_foreground||_closing)return;
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self refresh];return;}
    _requested=!_requested;[self updateRun];[self refresh];if(!_requested)[self exportLog];
}
- (void)cycle {
    // Keep modes separate; require no outstanding command buffers.
    if(_requested||[self inFlight]!=0||_failed)return;
    _mode=(_mode+1)%ModeCount;self.metalView.preferredFramesPerSecond=Rates[_mode/3];_lastAttempt=0;[self refresh];
}
- (void)closeProbe {
    _closing=YES;_requested=NO;[self updateRun];[self exportLog];
    if([self inFlight]==0)[self finishClose];else [self refresh];
}
- (void)finishClose {
    self.depth=nil;
    [self dismissViewControllerAnimated:YES completion:^{if(self.onClose)self.onClose();}];
}
- (void)refresh {
    if(!self.status)return;MetalStats a=_stats[_mode];
    NSUInteger n=Grids[_mode%3]*Grids[_mode%3];
    double hz=a.intervalSum>0?a.intervals/a.intervalSum:0;
    double presentedHz=a.presentSum>0?a.presentIntervals/a.presentSum:0;
    self.status.text=[NSString stringWithFormat:@"Native Metal | %@ | %lu cubes / %ld Hz\n%@ | thermal %ld | in flight %lu/%d\nCallbacks %.1f Hz | presented %.1f Hz | submitted %llu | complete %llu\nGPU mean %.2f ms | acquire mean %.2f ms | CPU %.2f ms\n%@",
      self.device.name?:@"Unavailable",(unsigned long)n,(long)Rates[_mode/3],
      _failed?@"FAILED":_closing?@"Draining":_requested?@"Running":@"Paused",
      (long)NSProcessInfo.processInfo.thermalState,(unsigned long)[self inFlight],Slots,hz,
      presentedHz,(unsigned long long)a.submitted,(unsigned long long)a.completed,a.gpuSamples?1000*a.gpuSum/a.gpuSamples:0,
      a.submitted?1000*a.acquireSum/a.submitted:0,a.submitted?1000*a.cpuSum/a.submitted:0,
      self.failure?:@"Pause before changing workload; export after drain."];
}
- (void)mtkView:(MTKView *)view drawableSizeWillChange:(CGSize)size {(void)view;(void)size;_lastAttempt=0;}
- (BOOL)depthForWidth:(NSUInteger)width height:(NSUInteger)height {
    if(self.depth.width==width&&self.depth.height==height)return YES;
    // No overlapping resize generations: allow the previous frames to drain.
    if([self inFlight]!=0)return NO;
    self.depth=nil;
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:width height:height mipmapped:NO];
    d.usage=MTLTextureUsageRenderTarget;d.storageMode=MTLStorageModeMemoryless;
    self.depth=[self.device newTextureWithDescriptor:d];self.depthMode=@"memoryless";
    if(!self.depth){d.storageMode=MTLStorageModePrivate;self.depth=[self.device newTextureWithDescriptor:d];self.depthMode=@"private";}
    if(!self.depth){[self fail:@"Depth allocation failed"];return NO;}
    ++_resizeCount;return YES;
}
- (void)drawInMTKView:(MTKView *)view {
    @autoreleasepool { [self drawFrame:view]; }
}
- (void)drawFrame:(MTKView *)view {
    if(!_visible||!_foreground||!_requested||_failed||_closing)return;
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){
        ++_thermalStops;_requested=NO;[self updateRun];[self refresh];[self exportLog];return;
    }
    const double start=CACurrentMediaTime();NSUInteger mode=_mode;MetalStats *s=&_stats[mode];++s->attempts;
    if(_lastAttempt>0&&start>_lastAttempt){double dt=start-_lastAttempt;s->intervalSum+=dt;s->intervalMax=MAX(s->intervalMax,dt);++s->intervals;recordTiming(&_hist[mode][HCallback],dt);}_lastAttempt=start;
    if(start-_lastUI>1.0){_lastUI=start;[self refresh];}
    if(!_freeMask){++s->busy;return;}
    CGSize size=view.drawableSize;
    if(size.width<1||size.height<1||size.width>4096||size.height>4096){++s->resizeSkips;return;}
    if(![self depthForWidth:(NSUInteger)size.width height:(NSUInteger)size.height]){++s->resizeSkips;return;}
    // Acquire drawable late, only after a free frame slot and resources exist.
    const double acquireStart=CACurrentMediaTime();id<CAMetalDrawable> drawable=view.currentDrawable;const double acquire=CACurrentMediaTime()-acquireStart;
    if(!drawable){++s->noDrawable;return;}
    if(drawable.texture.width!=self.depth.width||drawable.texture.height!=self.depth.height){++s->resizeSkips;return;}
    NSUInteger slot=(NSUInteger)__builtin_ctz((unsigned)_freeMask);_freeMask&=~(1u<<slot);
    FrameParams p={(float)fmod(start-_start,3600.0),(float)drawable.texture.width/(float)drawable.texture.height,(float)Grids[mode%3],0};
    memcpy(self.uniforms[slot].contents,&p,sizeof(p));
    id<MTLCommandBuffer> cmd=[self.queue commandBuffer];cmd.label=@"Platinum native frame";
    MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture=drawable.texture;pass.colorAttachments[0].loadAction=MTLLoadActionClear;
    pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(0.025,0.035,0.055,1);
    pass.depthAttachment.texture=self.depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.storeAction=MTLStoreActionDontCare;pass.depthAttachment.clearDepth=1;
    id<MTLRenderCommandEncoder> enc=[cmd renderCommandEncoderWithDescriptor:pass];
    if(!cmd||!enc){_freeMask|=1u<<slot;++s->errors;[self fail:@"Frame encoder creation failed"];return;}
    enc.label=@"Platinum opaque";[enc setRenderPipelineState:self.pipeline];[enc setDepthStencilState:self.depthState];
    [enc setVertexBuffer:self.vertices offset:0 atIndex:0];[enc setVertexBuffer:self.uniforms[slot] offset:0 atIndex:1];
    [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:36 indexType:MTLIndexTypeUInt16 indexBuffer:self.indices indexBufferOffset:0 instanceCount:Grids[mode%3]*Grids[mode%3]];
    [enc endEncoding];
    // Presentation ownership is independent of GPU slot completion.
    // Bound outstanding observers; do not retain the drawable or controller
    // in their callbacks. Missing callbacks remain visible in the export.
    if(_pendingPresent<PresentLimit){
        ++_pendingPresent;++s->presentTracked;
        uint64_t epoch=_runEpoch;
        __weak PlatinumMetalProbe *weakSelf=self;
        [drawable addPresentedHandler:^(id<MTLDrawable> displayed){
            double at=displayed.presentedTime;
            dispatch_async(dispatch_get_main_queue(),^{
                PlatinumMetalProbe *owner=weakSelf;
                if(!owner)return;
                --owner->_pendingPresent;
                MetalStats *a=&owner->_stats[mode];++a->presentCallbacks;
                if(!isfinite(at)||at<=0){++a->presentZero;}
                else{
                    ++a->presented;
                    double latency=at-start;
                    if(isfinite(latency)&&latency>=0){
                        a->latencySum+=latency;a->latencyMax=MAX(a->latencyMax,latency);
                        recordTiming(&owner->_hist[mode][HLatency],latency);
                    }else ++a->presentInvalidLatency;
                    if(epoch>a->presentEpoch){a->presentEpoch=epoch;a->presentLast=at;}
                    else if(epoch==a->presentEpoch&&at>a->presentLast){
                        double dt=at-a->presentLast;a->presentLast=at;
                        a->presentSum+=dt;a->presentMax=MAX(a->presentMax,dt);++a->presentIntervals;
                        recordTiming(&owner->_hist[mode][HPresent],dt);
                    }else ++a->presentOutOfOrder;
                }
                if(!owner->_requested&&owner->_pendingPresent==0&&[owner inFlight]==0){
                    [owner refresh];[owner exportLog];
                }
            });
        }];
    }else ++s->presentUntracked;
    [cmd presentDrawable:drawable];
    // Main-queue retirement keeps the two uniform slots exclusive and
    // bounds outstanding completion callbacks. No waitUntilCompleted.
    [cmd addCompletedHandler:^(id<MTLCommandBuffer> completed){
        BOOL ok=completed.status==MTLCommandBufferStatusCompleted;
        double gpu=completed.GPUEndTime-completed.GPUStartTime;
        BOOL valid=ok&&completed.GPUStartTime>0&&isfinite(gpu)&&gpu>0;
        NSString *error=ok?nil:completed.error.localizedDescription;
        dispatch_async(dispatch_get_main_queue(),^{
            MetalStats *a=&self->_stats[mode];self->_freeMask|=1u<<slot;
            if(ok){++a->completed;if(valid){++a->gpuSamples;a->gpuSum+=gpu;a->gpuMax=MAX(a->gpuMax,gpu);recordTiming(&self->_hist[mode][HGpu],gpu);}else ++a->invalidGpu;}
            else{++a->errors;[self fail:error?:@"Metal command buffer failed"];}
            if(!self->_requested&&[self inFlight]==0){[self refresh];[self exportLog];if(self->_closing)[self finishClose];}
        });
    }];
    ++s->submitted;s->acquireSum+=acquire;s->acquireMax=MAX(s->acquireMax,acquire);recordTiming(&_hist[mode][HAcquire],acquire);
    _maxInFlight=MAX(_maxInFlight,[self inFlight]);[cmd commit];
    double cpu=CACurrentMediaTime()-start;s->cpuSum+=cpu;s->cpuMax=MAX(s->cpuMax,cpu);
}
- (void)exportLog {
    if(!self.output)return;
    NSMutableArray *modes=[NSMutableArray arrayWithCapacity:ModeCount];
    for(NSUInteger i=0;i<ModeCount;i++){
        MetalStats a=_stats[i];NSUInteger n=Grids[i%3]*Grids[i%3];
        [modes addObject:@{@"instances":@(n),@"triangles_per_frame":@(n*12),@"requested_hz":@(Rates[i/3]),
          @"attempts":@(a.attempts),@"submitted":@(a.submitted),@"completed":@(a.completed),@"errors":@(a.errors),
          @"busy_skips":@(a.busy),@"no_drawable":@(a.noDrawable),@"resize_skips":@(a.resizeSkips),
          @"callback_intervals":@(a.intervals),@"callback_seconds":@(a.intervalSum),@"callback_max_ms":@(1000*a.intervalMax),
          @"cpu_submit_total_ms":@(1000*a.cpuSum),@"cpu_submit_max_ms":@(1000*a.cpuMax),
          @"drawable_acquire_total_ms":@(1000*a.acquireSum),@"drawable_acquire_max_ms":@(1000*a.acquireMax),
          @"gpu_samples":@(a.gpuSamples),@"gpu_invalid":@(a.invalidGpu),@"gpu_total_ms":@(1000*a.gpuSum),@"gpu_max_ms":@(1000*a.gpuMax),
          @"presentation_tracked":@(a.presentTracked),@"presentation_untracked":@(a.presentUntracked),
          @"presentation_callbacks":@(a.presentCallbacks),@"presented":@(a.presented),@"presentation_zero_or_invalid":@(a.presentZero),
          @"presentation_pending":@(a.presentTracked-a.presentCallbacks),@"presentation_out_of_order":@(a.presentOutOfOrder),
          @"presentation_intervals":@(a.presentIntervals),@"presentation_seconds":@(a.presentSum),
          @"presentation_max_ms":@(1000*a.presentMax),@"present_latency_invalid":@(a.presentInvalidLatency),
          @"present_latency_total_ms":@(1000*a.latencySum),@"present_latency_max_ms":@(1000*a.latencyMax),
          @"callback_hist":histSummary(&_hist[i][HCallback]),@"acquire_hist":histSummary(&_hist[i][HAcquire]),
          @"gpu_hist":histSummary(&_hist[i][HGpu]),@"present_interval_hist":histSummary(&_hist[i][HPresent]),
          @"present_latency_hist":histSummary(&_hist[i][HLatency])}];
    }
    NSDictionary *log=@{@"phase":@"2-native-metal",@"commit":self.commit,@"build":self.build,
      @"gpu":self.device.name?:@"none",@"apple_family_7":@([self.device supportsFamily:MTLGPUFamilyApple7]),
      @"apple_family_9":@([self.device supportsFamily:MTLGPUFamilyApple9]),
      @"apple_family_10":@([self.device supportsFamily:MTLGPUFamilyApple10]),
      @"shader_mode":self.shaderMode,@"depth_storage":self.depthMode,@"failed":@(_failed),@"failure":self.failure?:@"",
      @"frames_in_flight":@([self inFlight]),@"max_frames_in_flight":@(_maxInFlight),@"slot_limit":@(Slots),
      @"drawable_pool":@(((CAMetalLayer *)self.metalView.layer).maximumDrawableCount),
      @"presentation_pending":@(_pendingPresent),@"presentation_observer_limit":@(PresentLimit),
      @"scheduler":@"MTKView", @"screen_max_hz":@(self.view.window.windowScene.screen.maximumFramesPerSecond),
      @"low_power_mode":@(NSProcessInfo.processInfo.lowPowerModeEnabled),
      @"promotion_opt_in":@([NSBundle.mainBundle.infoDictionary[@"CADisableMinimumFrameDurationOnPhone"] boolValue]),
      @"memory_warnings":@(_memoryWarnings),@"thermal_stops":@(_thermalStops),@"thermal_state":@(NSProcessInfo.processInfo.thermalState),
      @"resize_count":@(_resizeCount),@"drawable_width":@(self.metalView.drawableSize.width),@"drawable_height":@(self.metalView.drawableSize.height),
      @"persistent_buffer_bytes":@(self.vertices.length+self.indices.length+Slots*256),@"modes":modes,
      @"measurement_note":@"Synthetic workload; callback and GPU completion rates are not displayed FPS. Presented timestamps measure reported drawable presentation, excluding pauses and out-of-order callbacks; gaps from untracked/invalid presentations can bias rates. CPU submit includes acquisition; latency is callback entry to presentation, not input latency. Histograms are 0.5 ms upper bounds, null if empty or percentile exceeds 128 ms."};
    NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
    if(!data||![data writeToURL:self.output options:NSDataWritingAtomic error:&error]){NSLog(@"Platinum Metal export failed: %@",error);self.status.text=@"Metal export failed";}
}
@end
