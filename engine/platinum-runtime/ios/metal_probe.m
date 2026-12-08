#import "metal_probe.h"
#import "world_probe.h"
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

// The resource exercise uses the same device and queue as the renderer,
// but is run only while presentation is paused. No GPU readback in normal frames.
enum { UploadSlots=2, UploadBufferBytes=65536, UploadWidth=64, UploadHeight=64,
       UploadRowBytes=UploadWidth*4, UploadTextureBytes=UploadRowBytes*UploadHeight,
       UploadBytes=UploadBufferBytes+UploadTextureBytes, UploadBudget=2*1024*1024,
       PipelineLimit=4 };
_Static_assert(UploadRowBytes%256==0 && UploadBufferBytes%256==0,"blit alignment");

@interface PlatinumUploadSlot : NSObject
@property(nonatomic,strong) id<MTLBuffer> staging;
@property(nonatomic,strong) id<MTLBuffer> readback;
@property(nonatomic,strong) id<MTLBuffer> geometry;
@property(nonatomic,strong) id<MTLTexture> texture;
@property(nonatomic) BOOL busy;
@property(nonatomic) NSUInteger bytes;
@end
@implementation PlatinumUploadSlot
@end

@interface PlatinumGPUResources : NSObject
@property(nonatomic,readonly) NSUInteger active;
- (instancetype)initWithDevice:(id<MTLDevice>)device queue:(id<MTLCommandQueue>)queue;
- (id<MTLRenderPipelineState>)pipelineForLibrary:(id<MTLLibrary>)library color:(MTLPixelFormat)color error:(NSError **)error;
- (BOOL)exercise:(void (^)(void))retired;
- (void)trim;
- (NSDictionary *)report;
@end

@implementation PlatinumGPUResources {
    id<MTLDevice> _device;
    id<MTLCommandQueue> _queue;
    id<MTLLibrary> _library;
    NSMutableDictionary<NSNumber *,id<MTLRenderPipelineState>> *_pipelines;
    NSArray<PlatinumUploadSlot *> *_slots;
    NSUInteger _active,_peakActive,_residentBytes,_peakBytes;
    uint64_t _allocations,_reuse,_trimCount,_pipelineHits,_pipelineMisses,_pipelineFailures;
    uint64_t _deferredTrimRequests,_deferredTrimCompletions,_arenaRebuilds;
    uint64_t _batches,_submitted,_completed,_verified,_errors,_rejected,_verifiedBytes,_sequence;
    double _pipelineBuildSeconds,_encodeSeconds,_gpuSeconds,_verifySeconds;
    BOOL _trimPending;
    NSString *_lastError;
}
- (instancetype)initWithDevice:(id<MTLDevice>)device queue:(id<MTLCommandQueue>)queue {
    if((self=[super init])){_device=device;_queue=queue;_pipelines=[NSMutableDictionary dictionaryWithCapacity:PipelineLimit];}
    return self;
}
- (NSUInteger)active{return _active;}
// Cache is scoped to a single shader library and the fixed opaque/depth32/sample1 ABI.
// A new shader ABI requires a new cache, not a guessed key match.
- (id<MTLRenderPipelineState>)pipelineForLibrary:(id<MTLLibrary>)library color:(MTLPixelFormat)color error:(NSError **)error {
    if(!library||(_library&&_library!=library)){++_pipelineFailures;return nil;}
    _library=library;
    NSNumber *key=@(color);
    id<MTLRenderPipelineState> existing=_pipelines[key];
    if(existing){++_pipelineHits;return existing;}
    if(_pipelines.count>=PipelineLimit){++_pipelineFailures;return nil;}
    ++_pipelineMisses;
    double begin=CACurrentMediaTime();
    MTLRenderPipelineDescriptor *desc=[MTLRenderPipelineDescriptor new];desc.label=@"Platinum opaque instanced";
    desc.vertexFunction=[library newFunctionWithName:@"platinum_vertex"];
    desc.fragmentFunction=[library newFunctionWithName:@"platinum_fragment"];
    desc.colorAttachments[0].pixelFormat=color;
    desc.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;desc.rasterSampleCount=1;
    id<MTLRenderPipelineState> pipeline=nil;
    if(desc.vertexFunction&&desc.fragmentFunction)pipeline=[_device newRenderPipelineStateWithDescriptor:desc error:error];
    _pipelineBuildSeconds+=CACurrentMediaTime()-begin;
    if(pipeline)_pipelines[key]=pipeline;else ++_pipelineFailures;
    return pipeline;
}
- (BOOL)prepare {
    if(_slots.count==UploadSlots){++_reuse;return YES;}
    if(_active)return NO;
    NSMutableArray<PlatinumUploadSlot *> *fresh=[NSMutableArray arrayWithCapacity:UploadSlots];
    NSUInteger bytes=0;
    for(NSUInteger i=0;i<UploadSlots;i++){
        PlatinumUploadSlot *slot=[PlatinumUploadSlot new];
        slot.staging=[_device newBufferWithLength:UploadBytes options:MTLResourceStorageModeShared];
        slot.readback=[_device newBufferWithLength:UploadBytes options:MTLResourceStorageModeShared];
        slot.geometry=[_device newBufferWithLength:UploadBufferBytes options:MTLResourceStorageModePrivate];
        MTLTextureDescriptor *desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:UploadWidth height:UploadHeight mipmapped:NO];
        desc.storageMode=MTLStorageModePrivate;desc.usage=MTLTextureUsageShaderRead;
        slot.texture=[_device newTextureWithDescriptor:desc];
        if(!slot.staging||!slot.readback||!slot.geometry||!slot.texture){_lastError=@"Upload resource allocation failed";return NO;}
        slot.bytes=slot.staging.allocatedSize+slot.readback.allocatedSize+slot.geometry.allocatedSize+slot.texture.allocatedSize;
        if(slot.bytes>UploadBudget-bytes){_lastError=@"Upload arena allocation exceeds budget";return NO;}
        bytes+=slot.bytes;[fresh addObject:slot];
    }
    _slots=[fresh copy];_residentBytes=bytes;_peakBytes=MAX(_peakBytes,bytes);_allocations+=UploadSlots*4;
    if(_trimCount)++_arenaRebuilds;
    return YES;
}
- (void)trim {
    // Command buffers retain resources; do not recycle or discard an active slot.
    if(_active){if(!_trimPending)++_deferredTrimRequests;_trimPending=YES;return;}
    if(_slots){_slots=nil;_residentBytes=0;++_trimCount;}
    if(_trimPending)++_deferredTrimCompletions;
    _trimPending=NO;
}
- (BOOL)exercise:(void (^)(void))retired {
    if(_active||_trimPending){++_rejected;return NO;}
    if(![self prepare]){++_errors;return NO;}
    ++_batches;
    BOOL all=YES;
    for(PlatinumUploadSlot *slot in _slots){
        double start=CACurrentMediaTime();
        uint64_t sequence=++_sequence;
        uint8_t *src=slot.staging.contents;
        for(NSUInteger i=0;i<UploadBytes;i++)src[i]=(uint8_t)((i*131u+(i>>8)+sequence*17u)&255u);
        memset(slot.readback.contents,0,UploadBytes);
        id<MTLCommandBuffer> cmd=[_queue commandBuffer];
        id<MTLBlitCommandEncoder> blit=[cmd blitCommandEncoder];
        if(!cmd||!blit){++_errors;_lastError=@"Upload encoder creation failed";all=NO;continue;}
        cmd.label=@"Platinum bounded upload / verify";
        [blit copyFromBuffer:slot.staging sourceOffset:0 toBuffer:slot.geometry destinationOffset:0 size:UploadBufferBytes];
        [blit copyFromBuffer:slot.staging sourceOffset:UploadBufferBytes sourceBytesPerRow:UploadRowBytes sourceBytesPerImage:UploadTextureBytes sourceSize:MTLSizeMake(UploadWidth,UploadHeight,1) toTexture:slot.texture destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];
        // Explicit diagnostic-only round trip on the same queue, tracked hazards.
        [blit copyFromBuffer:slot.geometry sourceOffset:0 toBuffer:slot.readback destinationOffset:0 size:UploadBufferBytes];
        [blit copyFromTexture:slot.texture sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(UploadWidth,UploadHeight,1) toBuffer:slot.readback destinationOffset:UploadBufferBytes destinationBytesPerRow:UploadRowBytes destinationBytesPerImage:UploadTextureBytes];
        [blit endEncoding];
        slot.busy=YES;++_active;++_submitted;_peakActive=MAX(_peakActive,_active);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> completed){
            BOOL ok=completed.status==MTLCommandBufferStatusCompleted;
            double gpu=completed.GPUEndTime-completed.GPUStartTime;
            NSString *message=ok?nil:completed.error.localizedDescription;
            dispatch_async(dispatch_get_main_queue(),^{
                ++self->_completed;
                if(ok){
                    if(isfinite(gpu)&&gpu>0)self->_gpuSeconds+=gpu;
                    double verify=CACurrentMediaTime();
                    BOOL equal=memcmp(slot.staging.contents,slot.readback.contents,UploadBytes)==0;
                    self->_verifySeconds+=CACurrentMediaTime()-verify;
                    if(equal){++self->_verified;self->_verifiedBytes+=UploadBytes;}
                    else{++self->_errors;self->_lastError=@"GPU buffer/texture readback mismatch";}
                }else{++self->_errors;self->_lastError=message?:@"Upload command failed";}
                slot.busy=NO;--self->_active;
                if(!self->_active&&self->_trimPending)[self trim];
                if(retired)retired();
            });
        }];
        [cmd commit];_encodeSeconds+=CACurrentMediaTime()-start;
    }
    return all;
}
- (NSDictionary *)report {
    return @{@"upload_slot_limit":@(UploadSlots),@"upload_slots_active":@(_active),@"upload_slots_peak":@(_peakActive),
       @"upload_budget_bytes":@(UploadBudget),@"upload_resident_allocated_bytes":@(_residentBytes),@"upload_peak_allocated_bytes":@(_peakBytes),
       @"upload_payload_bytes_per_slot":@(UploadBytes),@"upload_resource_allocations":@(_allocations),@"upload_arena_reuses":@(_reuse),
       @"upload_trims":@(_trimCount),@"upload_trim_pending":@(_trimPending),@"upload_batches":@(_batches),
       @"upload_deferred_trim_requests":@(_deferredTrimRequests),@"upload_deferred_trim_completions":@(_deferredTrimCompletions),
       @"upload_arena_rebuilds":@(_arenaRebuilds),
       @"upload_submitted":@(_submitted),@"upload_completed":@(_completed),@"upload_verified":@(_verified),@"upload_errors":@(_errors),
       @"upload_rejected":@(_rejected),@"upload_verified_bytes":@(_verifiedBytes),
       @"upload_encode_total_ms":@(_encodeSeconds*1000),@"upload_gpu_total_ms":@(_gpuSeconds*1000),@"upload_verify_total_ms":@(_verifySeconds*1000),
       @"pipeline_entries":@(_pipelines.count),@"pipeline_limit":@(PipelineLimit),@"pipeline_hits":@(_pipelineHits),@"pipeline_misses":@(_pipelineMisses),
       @"pipeline_failures":@(_pipelineFailures),@"pipeline_build_total_ms":@(_pipelineBuildSeconds*1000),@"last_error":_lastError?:@"",
       @"device_current_allocated_bytes":@(_device.currentAllocatedSize),
       @"scope":@"Fixed two-slot synthetic buffer/texture upload arena; readback diagnostic only; not game asset residency."};
}
@end

@interface PlatinumMetalProbe () <MTKViewDelegate> {
    MetalStats _stats[ModeCount];
    TimingHist _hist[ModeCount][HistCount];
    uint64_t _runEpoch;
    NSUInteger _pendingPresent;
    NSUInteger _simulatedPressureTests,_backgroundTrims;
    NSUInteger _freeMask,_mode,_maxInFlight,_resizeCount,_memoryWarnings,_thermalStops;
    double _lastAttempt,_lastUI,_start;
    BOOL _foreground,_requested,_failed,_visible,_closing,_dismissIssued;
}
@property(nonatomic,strong) MTKView *metalView;
@property(nonatomic,strong) UILabel *status;
@property(nonatomic,strong) id<MTLDevice> device;
@property(nonatomic,strong) id<MTLCommandQueue> queue;
@property(nonatomic,strong) PlatinumGPUResources *resources;
@property(nonatomic,strong) PlatinumWorldProbe *worldProbe;
@property(nonatomic,strong) id<MTLLibrary> shaderLibrary;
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
      [self button:@"Resources" action:@selector(testResources)]]];
    bar.distribution=UIStackViewDistributionFillEqually;bar.axis=UILayoutConstraintAxisHorizontal;
    UIStackView *actions=[[UIStackView alloc]initWithArrangedSubviews:@[
      [self button:@"Recovery" action:@selector(testRecovery)],
      [self button:@"Asset ABI" action:@selector(testWorldAsset)],
      [self button:@"Export" action:@selector(exportLog)],
      [self button:@"Close" action:@selector(closeProbe)]]];
    actions.distribution=UIStackViewDistributionFillEqually;actions.axis=UILayoutConstraintAxisHorizontal;
    UIStackView *stack=[[UIStackView alloc]initWithArrangedSubviews:@[self.status,bar,actions,self.metalView]];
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
    self.shaderLibrary=library;
    self.resources=[[PlatinumGPUResources alloc]initWithDevice:self.device queue:self.queue];
    self.worldProbe=[[PlatinumWorldProbe alloc]initWithDevice:self.device queue:self.queue library:library];
    self.pipeline=[self.resources pipelineForLibrary:library color:self.metalView.colorPixelFormat error:&error];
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
    [super viewDidAppear:animated];_visible=YES;_closing=NO;_dismissIssued=NO;[self refresh];
}
- (void)viewWillDisappear:(BOOL)animated {
    [super viewWillDisappear:animated];_visible=NO;_requested=NO;[self updateRun];[self.resources trim];[self exportLog];
}
- (void)setForegroundActive:(BOOL)active {
    BOOL wasForeground=_foreground;
    _foreground=active;
    if(!active){
        _requested=NO;[self updateRun];
        if(wasForeground){++_backgroundTrims;[self releaseTransientResources];}
        if(self.isViewLoaded)[self exportLog];
    }else if(self.isViewLoaded)[self refresh];
}
// Shared real/simulated pressure and background cleanup. The retained-reference
// render command buffer owns any submitted depth attachment until completion.
- (void)releaseTransientResources {
    self.depth=nil;[self.resources trim];
}
- (void)applyMemoryPressure {
    _requested=NO;[self updateRun];[self releaseTransientResources];
    if(self.isViewLoaded){[self refresh];[self exportLog];}
}
- (void)noteMemoryWarning {
    ++_memoryWarnings;[self applyMemoryPressure];
}
- (void)fail:(NSString *)message {
    self.failure=message;_failed=YES;_requested=NO;[self updateRun];[self refresh];[self exportLog];
}
- (void)updateRun {
    _lastAttempt=0;++_runEpoch;
    self.metalView.paused=!(_visible&&_foreground&&_requested&&!_failed&&!_closing);
}
- (void)toggle {
    if(_failed||!_foreground||_closing||self.resources.active||self.worldProbe.active)return;
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self refresh];return;}
    _requested=!_requested;[self updateRun];[self refresh];if(!_requested)[self exportLog];
}
- (void)testWorldAsset {
    if(_requested||[self inFlight]||_pendingPresent||_failed||_closing||!_visible||!_foreground||self.resources.active||self.worldProbe.active){
        self.status.text=@"Pause and drain before asset ABI test.";return;
    }
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self refresh];return;}
    __weak PlatinumMetalProbe *weakSelf=self;
    BOOL accepted=[self.worldProbe run:^{PlatinumMetalProbe *owner=weakSelf;if(owner){[owner refresh];[owner exportLog];}}];
    [self refresh];[self exportLog];
    if(!accepted)self.status.text=@"Asset ABI test failed or rejected; export log.";
}
- (void)testResources { [self startResourceTestWithPressure:NO]; }
- (void)testRecovery { [self startResourceTestWithPressure:YES]; }
- (void)startResourceTestWithPressure:(BOOL)pressure {
    if(_requested||[self inFlight]||_pendingPresent||_failed||_closing||!_visible||!_foreground||self.resources.active||self.worldProbe.active){
        self.status.text=@"Pause and drain rendering before the resource test.";return;
    }
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self refresh];return;}
    NSError *error=nil;
    id<MTLRenderPipelineState> cached=[self.resources pipelineForLibrary:self.shaderLibrary color:self.metalView.colorPixelFormat error:&error];
    if(cached!=self.pipeline){[self fail:error.localizedDescription?:@"Pipeline cache identity mismatch"];return;}
    __weak PlatinumMetalProbe *weakSelf=self;
    BOOL accepted=[self.resources exercise:^{
        PlatinumMetalProbe *owner=weakSelf;if(!owner)return;
        if(!owner.resources.active){[owner refresh];[owner exportLog];}
    }];
    // On this main-thread owner, retirement callbacks cannot execute until
    // the action returns. Trigger the exact pressure cleanup while uploads
    // are outstanding, without allocating artificial memory pressure.
    if(pressure&&accepted&&self.resources.active){
        ++_simulatedPressureTests;[self applyMemoryPressure];
    }else{[self refresh];[self exportLog];}
    if(!accepted&&!self.resources.active)self.status.text=@"Resource test rejected or failed; export diagnostics.";
}
- (void)cycle {
    // Keep modes separate; require no outstanding command buffers.
    if(_requested||[self inFlight]!=0||_failed||self.resources.active||self.worldProbe.active)return;
    _mode=(_mode+1)%ModeCount;self.metalView.preferredFramesPerSecond=Rates[_mode/3];_lastAttempt=0;[self refresh];
}
- (void)closeProbe {
    if(_closing||_dismissIssued)return;
    if(self.resources.active||self.worldProbe.active){self.status.text=@"Resource commands draining; close after completion.";return;}
    _closing=YES;_requested=NO;[self updateRun];[self exportLog];
    if([self inFlight]==0)[self finishClose];else [self refresh];
}
- (void)finishClose {
    if(_dismissIssued)return;
    _dismissIssued=YES;[self releaseTransientResources];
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
      self.failure?:self.resources.active?@"Resource test running / draining":@"Pause before workload/resources; export after drain."];
    // Read resource statistics only outside steady rendering, not each frame.
    if(!_requested&&self.resources){
        NSDictionary *r=[self.resources report];
        self.status.text=[self.status.text stringByAppendingFormat:@"\nUploads %@/%@ | trims %@ | rebuilds %@ | %@",
            r[@"upload_verified"],r[@"upload_submitted"],r[@"upload_trims"],r[@"upload_arena_rebuilds"],
            self.resources.active?@"Draining":@"Idle"];
        NSDictionary *world=[self.worldProbe report];
        self.status.text=[self.status.text stringByAppendingFormat:@"\nAsset ABI %@/%@ | %@",world[@"verified"],world[@"submitted"],self.worldProbe.active?@"Draining":@"Idle"];
    }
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
      @"memory_warnings":@(_memoryWarnings),@"simulated_pressure_tests":@(_simulatedPressureTests),
      @"background_trim_requests":@(_backgroundTrims),@"thermal_stops":@(_thermalStops),@"thermal_state":@(NSProcessInfo.processInfo.thermalState),
      @"resize_count":@(_resizeCount),@"drawable_width":@(self.metalView.drawableSize.width),@"drawable_height":@(self.metalView.drawableSize.height),
      @"persistent_buffer_bytes":@(self.vertices.length+self.indices.length+Slots*256),@"modes":modes,
      @"depth_allocated_bytes":@(self.depth.allocatedSize),
      @"resources":[self.resources report]?:@{},
      @"world_asset_backend":[self.worldProbe report]?:@{},
      @"measurement_note":@"Synthetic workload; callback and GPU completion rates are not displayed FPS. Presented timestamps measure reported drawable presentation, excluding pauses and out-of-order callbacks; gaps from untracked/invalid presentations can bias rates. CPU submit includes acquisition; latency is callback entry to presentation, not input latency. Histograms are 0.5 ms upper bounds, null if empty or percentile exceeds 128 ms."};
    NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
    if(!data||![data writeToURL:self.output options:NSDataWritingAtomic error:&error]){NSLog(@"Platinum Metal export failed: %@",error);self.status.text=@"Metal export failed";}
}
@end
