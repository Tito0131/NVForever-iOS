// Standalone Stage 1.2 UIKit probe. No game data, GPU rendering or game ticks.
#import <UIKit/UIKit.h>
#import <MetalKit/MetalKit.h>
#import <QuartzCore/QuartzCore.h>
#import <time.h>
#import "platinum_runtime.h"
#import "scheduler_probe.h"
#import "metal_probe.h"
#import "graphics_probe.h"

typedef struct {
    uint64_t samples, callbacks, worldSamples, menuSamples, rebases, blocked, first;
    uint64_t wall, active, world, excluded, grants, pending, maxPending, overloads;
    uint64_t ffiSum, ffiMax, ffiCount, ffiOverBudget, maxWall;
} TimingStats;
typedef struct { uint64_t intervals, sum, min, max; } CallbackStats;
static BOOL nowNS(uint64_t *out) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0 || ts.tv_sec < 0 ||
        ts.tv_nsec < 0 || ts.tv_nsec >= 1000000000L) return NO;
    uint64_t sec=(uint64_t)ts.tv_sec, ns=(uint64_t)ts.tv_nsec;
    if (sec > (UINT64_MAX-ns)/1000000000ULL) return NO;
    *out=sec*1000000000ULL+ns; return YES;
}
static const NSInteger Rates[] = {30,60,120};

@interface PlatinumProbeScene : UIResponder <UIWindowSceneDelegate> {
    TimingStats _timing;
    CallbackStats _rates[3];
    uint64_t _lastCallback;
    BOOL _hasLastCallback;
}
@property(nonatomic,strong) UIWindow *window;
@property(nonatomic,strong) UILabel *status;
@property(nonatomic,strong) UILabel *timingStatus;
@property(nonatomic,strong) UILabel *schedulerStatus;
@property(nonatomic,strong) PlatinumSchedulerProbe *schedulerProbe;
@property(nonatomic,strong) PlatinumMetalProbe *metalProbe;
@property(nonatomic,strong) NSMutableArray<NSString *> *history;
@property(nonatomic,strong) CADisplayLink *displayLink;
@property(nonatomic,strong) NSTimer *holdTimer;
@property(nonatomic,assign) BOOL ownsRuntime;
@property(nonatomic,assign) BOOL failed;
@property(nonatomic,assign) BOOL foregroundActive;
@property(nonatomic,assign) BOOL menuMode;
@property(nonatomic,assign) BOOL graphicsRunning;
@property(nonatomic,assign) BOOL graphicsCancelled;
@property(nonatomic,strong) UIView *graphicsPreview;
@property(nonatomic,assign) NSInteger rateIndex;
@property(nonatomic,assign) NSUInteger holdRequests;
@property(nonatomic,assign) NSUInteger holdCompleted;
@property(nonatomic,assign) NSUInteger modeChanges;
@property(nonatomic,assign) NSUInteger rateChanges;
@end

@implementation PlatinumProbeScene
- (NSString *)sourceCommit { return [NSBundle.mainBundle objectForInfoDictionaryKey:@"PlatinumSourceCommit"] ?: @"unknown"; }
- (NSString *)buildNumber { return [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleVersion"] ?: @"unknown"; }
- (NSURL *)document:(NSString *)name {
    NSURL *docs=[[[NSFileManager defaultManager] URLsForDirectory:NSDocumentDirectory inDomains:NSUserDomainMask] firstObject];
    return [docs URLByAppendingPathComponent:name];
}
- (void)refreshTimingStatus {
    self.timingStatus.text=[NSString stringWithFormat:@"Mode: %@ | request: %ld Hz\nSamples: %llu | grants: %llu\nRebases: %llu | max backlog: %llu\n%@",
        self.menuMode?@"Menu":@"World",(long)Rates[self.rateIndex],
        (unsigned long long)_timing.samples,(unsigned long long)_timing.grants,
        (unsigned long long)_timing.rebases,(unsigned long long)(_timing.maxPending/1000000000ULL),
        self.failed?@"FAILED — stopped":@"Synthetic timing, not game FPS"];
}
- (void)writeTiming {
    NSMutableArray *buckets=[NSMutableArray arrayWithCapacity:3];
    for (int i=0;i<3;++i) {
        CallbackStats b=_rates[i];
        [buckets addObject:@{@"requested_hz":@(Rates[i]),@"intervals":@(b.intervals),
          @"sum_ns":@(b.sum),@"min_ns":@(b.min),@"max_ns":@(b.max)}];
    }
    NSDictionary *log=@{
        @"stage":@"1.2",@"build":[self buildNumber],@"commit":[self sourceCommit],
        @"failed":@(self.failed),@"clock":@"CLOCK_MONOTONIC",
        @"samples":@(_timing.samples),@"display_callbacks":@(_timing.callbacks),
        @"first":@(_timing.first),@"rebases":@(_timing.rebases),@"blocked":@(_timing.blocked),
        @"world_samples":@(_timing.worldSamples),@"menu_samples":@(_timing.menuSamples),
        @"wall_ns":@(_timing.wall),@"active_ns":@(_timing.active),@"world_ns":@(_timing.world),
        @"excluded_ns":@(_timing.excluded),@"max_interval_ns":@(_timing.maxWall),
        @"synthetic_grants":@(_timing.grants),@"pending_credit":@(_timing.pending),
        @"max_pending_credit":@(_timing.maxPending),@"overload_samples":@(_timing.overloads),
        @"synthetic_hz":@60,@"max_grants_per_world_sample":@4,
        @"ffi_measurements":@(_timing.ffiCount),@"ffi_total_ns":@(_timing.ffiSum),
        @"ffi_max_ns":@(_timing.ffiMax),@"ffi_over_50us":@(_timing.ffiOverBudget),
        @"callback_intervals_by_requested_rate":buckets,
        @"rate_changes":@(self.rateChanges),@"mode_changes":@(self.modeChanges),
        @"hold_requests":@(self.holdRequests),@"hold_completed":@(self.holdCompleted)
    };
    NSError *error=nil;
    NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
    NSURL *url=[self document:@"Platinum-Timing.txt"];
    if (!data || !url || ![data writeToURL:url options:NSDataWritingAtomic error:&error]) {
        NSLog(@"Timing diagnostic write failed: %@",error);
        self.timingStatus.text=@"Timing diagnostic export failed";
    }
}
- (void)report:(NSString *)event phase:(int32_t)code {
    if (code<0) {
        self.failed=YES; self.displayLink.paused=YES;
        if (self.ownsRuntime) platinum_runtime_stop();
    }
    NSString *line=[NSString stringWithFormat:@"%@ %@ phase=%d failed=%d",NSDate.date.description,event,(int)code,(int)self.failed];
    NSLog(@"%@",line);
    if (!self.history) self.history=[NSMutableArray array];
    [self.history addObject:line];
    if (self.history.count>64) [self.history removeObjectAtIndex:0];
    NSString *log=[NSString stringWithFormat:@"Platinum Stage 1.2 build=%@ commit=%@\n%@",[self buildNumber],[self sourceCommit],[self.history componentsJoinedByString:@"\n"]];
    NSError *error=nil;
    NSURL *url=[self document:@"Platinum-Lifecycle.txt"];
    if (!url || ![log writeToURL:url atomically:YES encoding:NSUTF8StringEncoding error:&error])
        NSLog(@"Lifecycle diagnostic write failed: %@",error);
    NSUInteger count=MIN((NSUInteger)6,self.history.count);
    NSString *tail=[[self.history subarrayWithRange:NSMakeRange(self.history.count-count,count)] componentsJoinedByString:@"\n"];
    self.status.text=[NSString stringWithFormat:@"Platinum Stage 1.2\n%@\n%@",self.failed?@"FAILED":@"Lifecycle probe",tail];
    [self refreshTimingStatus];
    [self writeTiming];
}
- (BOOL)sampleAt:(uint64_t)now callback:(BOOL)callback {
    if (!self.ownsRuntime || self.failed) return NO;
    uint64_t start,end;
    if (!nowNS(&start)) { [self report:@"clock/error" phase:-9]; return NO; }
    PlatinumTimingReading r=platinum_timing_sample(now,self.menuMode?1:0);
    if (!nowNS(&end) || end<start || r.status<0) {
        [self report:@"timing/error" phase:r.status<0?r.status:-9]; return NO;
    }
    if (r.kind>4 || r.world_ns>r.active_ns || r.active_ns>r.wall_ns || r.granted>4) {
        [self report:@"timing/invariant" phase:-10]; return NO;
    }
    // Session totals are bounded by monotonic elapsed time. Stop on unexpected
    // counter overflow rather than producing ambiguous diagnostics.
    uint64_t cost=end-start;
    if (UINT64_MAX-_timing.wall<r.wall_ns || UINT64_MAX-_timing.ffiSum<cost ||
        UINT64_MAX-_timing.grants<r.granted || _timing.samples==UINT64_MAX) {
        [self report:@"timing/overflow" phase:-11]; return NO;
    }
    ++_timing.samples; ++_timing.ffiCount;
    _timing.ffiSum+=cost; _timing.ffiMax=MAX(_timing.ffiMax,cost);
    if (cost>50000) ++_timing.ffiOverBudget;
    _timing.wall+=r.wall_ns; _timing.active+=r.active_ns; _timing.world+=r.world_ns;
    _timing.excluded+=r.wall_ns-r.active_ns; _timing.maxWall=MAX(_timing.maxWall,r.wall_ns);
    _timing.grants+=r.granted; _timing.pending=r.pending_credit;
    _timing.maxPending=MAX(_timing.maxPending,r.pending_credit);
    if (r.kind==0) ++_timing.first;
    else if (r.kind==1) ++_timing.rebases;
    else if (r.kind==2) ++_timing.blocked;
    else if (r.kind==3) { ++_timing.worldSamples; if(r.pending_credit>=1000000000ULL) ++_timing.overloads; }
    else ++_timing.menuSamples;
    if (callback) {
        ++_timing.callbacks;
        CallbackStats *b=&_rates[self.rateIndex];
        if (_hasLastCallback && now>=_lastCallback) {
            uint64_t interval=now-_lastCallback;
            if (UINT64_MAX-b->sum<interval || b->intervals==UINT64_MAX) {
                [self report:@"callback/overflow" phase:-11]; return NO;
            }
            b->min=b->intervals?MIN(b->min,interval):interval;
            b->max=MAX(b->max,interval); b->sum+=interval; ++b->intervals;
        }
        _lastCallback=now; _hasLastCallback=YES;
        // UI-only summary, not included in the measured FFI span.
        if (_timing.callbacks%120==0) [self refreshTimingStatus];
    }
    return YES;
}
- (BOOL)sampleNow {
    uint64_t now;
    if (!nowNS(&now)) { [self report:@"clock/error" phase:-9]; return NO; }
    return [self sampleAt:now callback:NO];
}
- (void)displayTick:(CADisplayLink *)link {
    (void)link;
    if (!self.foregroundActive || self.failed) return;
    uint64_t now;
    if (!nowNS(&now)) { [self report:@"clock/error" phase:-9]; return; }
    [self sampleAt:now callback:YES];
}
- (void)applyRate {
    float hz=(float)Rates[self.rateIndex];
    self.displayLink.preferredFrameRateRange=CAFrameRateRangeMake(hz,hz,hz);
    _hasLastCallback=NO;
}
- (void)startDisplay {
    if (self.failed || !self.ownsRuntime || self.metalProbe.visible || self.graphicsRunning) return;
    if (!self.displayLink) {
        self.displayLink=[CADisplayLink displayLinkWithTarget:self selector:@selector(displayTick:)];
        [self applyRate];
        [self.displayLink addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    }
    _hasLastCallback=NO;
    self.displayLink.paused=NO;
}
- (void)pauseDisplay {
    [self.holdTimer invalidate]; self.holdTimer=nil;
    [self.schedulerProbe cancel];
    self.displayLink.paused=YES; _hasLastCallback=NO;
}
- (void)toggleMode {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.graphicsRunning) return;
    uint64_t now;
    if (!nowNS(&now)) { [self report:@"clock/error" phase:-9]; return; }
    // Sample old and new modes at the same boundary: no unaccounted menu edge.
    if (![self sampleAt:now callback:NO]) return;
    self.menuMode=!self.menuMode; ++self.modeChanges;
    [self sampleAt:now callback:NO];
    [self refreshTimingStatus]; [self writeTiming];
}
- (void)cycleRate {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.graphicsRunning) return;
    self.rateIndex=(self.rateIndex+1)%3; ++self.rateChanges;
    [self applyRate]; [self refreshTimingStatus]; [self writeTiming];
}
- (void)holdCallbacks {
    if (!self.foregroundActive || self.failed || self.holdTimer || !self.displayLink || self.menuMode || self.schedulerProbe.running || self.graphicsRunning) return;
    if (![self sampleNow]) return;
    ++self.holdRequests;
    // Deliberately skip callbacks, never block the main thread or sleep the CPU.
    self.displayLink.paused=YES;
    __weak PlatinumProbeScene *weakSelf=self;
    self.holdTimer=[NSTimer scheduledTimerWithTimeInterval:0.5 repeats:NO block:^(NSTimer *timer){
        PlatinumProbeScene *strongSelf=weakSelf;
        if (!strongSelf || strongSelf.holdTimer!=timer) return;
        strongSelf.holdTimer=nil;
        if (strongSelf.foregroundActive && !strongSelf.failed) {
            ++strongSelf.holdCompleted;
            strongSelf.displayLink.paused=NO;
        }
    }];
}
- (void)runScheduler {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.holdTimer || self.graphicsRunning) return;
    NSURL *output=[self document:@"Platinum-Scheduler.txt"];
    if (!output) { self.schedulerStatus.text=@"Documents unavailable"; return; }
    self.schedulerStatus.text=@"Scheduler benchmark running. Keep app foreground; avoid other tests.";
    __weak PlatinumProbeScene *weakSelf=self;
    if (![self.schedulerProbe startWithCommit:[self sourceCommit] build:[self buildNumber] output:output completion:^(NSString *message){
        weakSelf.schedulerStatus.text=message;
    }]) self.schedulerStatus.text=@"Scheduler already running";
}
- (void)runHardening {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.holdTimer || self.graphicsRunning) return;
    NSURL *output=[self document:@"Platinum-Hardening.txt"];
    if (!output) { self.schedulerStatus.text=@"Documents unavailable"; return; }
    self.schedulerStatus.text=@"Running final hardening checks.";
    __weak PlatinumProbeScene *weakSelf=self;
    if (![self.schedulerProbe startHardeningWithCommit:[self sourceCommit] build:[self buildNumber] output:output completion:^(NSString *message){
        weakSelf.schedulerStatus.text=message;
    }]) self.schedulerStatus.text=@"Scheduler already running";
}
- (void)runScene {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.holdTimer || self.graphicsRunning) return;
    NSURL *output=[self document:@"Platinum-Scene.txt"];
    if (!output) { self.schedulerStatus.text=@"Documents unavailable"; return; }
    self.schedulerStatus.text=@"Running Stage 1.5 scene checks.";
    __weak PlatinumProbeScene *weakSelf=self;
    if (![self.schedulerProbe startSceneWithCommit:[self sourceCommit] build:[self buildNumber] output:output completion:^(NSString *message){
        weakSelf.schedulerStatus.text=message;
    }]) self.schedulerStatus.text=@"Probe already running";
}
- (void)runMemory {
    if (!self.foregroundActive || self.failed || self.schedulerProbe.running || self.holdTimer || self.graphicsRunning) return;
    NSURL *output=[self document:@"Platinum-Memory.txt"];
    if (!output) { self.schedulerStatus.text=@"Documents unavailable"; return; }
    self.schedulerStatus.text=@"Running Stage 1.4 memory checks.";
    __weak PlatinumProbeScene *weakSelf=self;
    if (![self.schedulerProbe startMemoryWithCommit:[self sourceCommit] build:[self buildNumber] output:output completion:^(NSString *message){
        weakSelf.schedulerStatus.text=message;
    }]) self.schedulerStatus.text=@"Probe already running";
}
- (void)runMetal {
    if(!self.foregroundActive||self.failed||self.schedulerProbe.running||self.holdTimer||self.metalProbe.visible||self.graphicsRunning)return;
    NSURL *output=[self document:@"Platinum-Metal.txt"];if(!output)return;
    [self pauseDisplay];
    if(!self.metalProbe){
        self.metalProbe=[[PlatinumMetalProbe alloc]initWithCommit:[self sourceCommit] build:[self buildNumber] output:output];
        self.metalProbe.modalPresentationStyle=UIModalPresentationFullScreen;
        __weak PlatinumProbeScene *weakSelf=self;
        self.metalProbe.onClose=^{PlatinumProbeScene *owner=weakSelf;if(owner.foregroundActive){[owner sampleNow];[owner startDisplay];}};
    }
    [self.metalProbe setForegroundActive:self.foregroundActive];
    [self.window.rootViewController presentViewController:self.metalProbe animated:YES completion:nil];
}
- (void)runGraphicsFixture {
    if(!self.foregroundActive||self.failed||self.schedulerProbe.running||self.holdTimer||self.metalProbe.visible||self.graphicsRunning)return;
    if(NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){self.schedulerStatus.text=@"Graphics fixture refused: thermal pressure";return;}
    NSURL *output=[self document:@"Platinum-Graphics.txt"];if(!output)return;
    // A prior successful file must not masquerade as this test's result.
    NSFileManager *files=NSFileManager.defaultManager;
    if([files fileExistsAtPath:output.path]&&![files removeItemAtURL:output error:NULL]){self.schedulerStatus.text=@"Cannot clear previous graphics diagnostic";return;}
    self.graphicsRunning=YES;self.graphicsCancelled=NO;[self pauseDisplay];
    self.schedulerStatus.text=@"Phase 4 GPU fixture running";
    NSString *commit=[self sourceCommit],*build=[self buildNumber];
    __weak PlatinumProbeScene *weakSelf=self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        NSDictionary *result=PlatinumGraphicsFixtureRun();
        dispatch_async(dispatch_get_main_queue(),^{
            PlatinumProbeScene *owner=weakSelf;if(!owner)return;
            void (^exportResult)(NSDictionary *)=^(NSDictionary *completeResult){
            PlatinumProbeScene *owner=weakSelf;if(!owner)return;
            BOOL cancelled=owner.graphicsCancelled||!owner.foregroundActive||owner.failed;
            owner.graphicsRunning=NO;
            [owner.graphicsPreview removeFromSuperview];owner.graphicsPreview=nil;
            NSMutableDictionary *log=[NSMutableDictionary dictionaryWithDictionary:cancelled?@{@"passed":@NO,@"cancelled":@YES}:completeResult];
            log[@"build"]=build;log[@"commit"]=commit;log[@"stage"]=cancelled?@"cancelled":(log[@"stage"]?:@"phase4_fixture");
            NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            owner.schedulerStatus.text=!written?@"Graphics diagnostic export failed":cancelled?@"Graphics fixture cancelled":([completeResult[@"passed"] boolValue]?@"Phase 4 GPU fixture PASSED":@"Phase 4 GPU fixture FAILED");
            if(owner.foregroundActive&&!owner.failed){[owner sampleNow];[owner startDisplay];}
            };
            if(owner.graphicsCancelled||!owner.foregroundActive||owner.failed||![result[@"passed"] boolValue]){exportResult(result);return;}
            owner.schedulerStatus.text=@"Phase 4 ownership and Metal presentation test";
            UIView *host=owner.window.rootViewController.view;
            if(!host.window||CGRectGetWidth(host.bounds)<64||CGRectGetHeight(host.bounds)<64){
                exportResult(@{@"passed":@NO,@"stage":@"presentation_setup",@"error":@"Visible host unavailable"});return;
            }
            // Fixed-size visible synthetic preview. Scene remains 32x32; the
            // drawable tests direct GPU presentation, not full game resolution.
            CGFloat side=MIN(192,MIN(CGRectGetWidth(host.bounds),CGRectGetHeight(host.bounds))-32);
            MTKView *preview=[[MTKView alloc]initWithFrame:CGRectMake((CGRectGetWidth(host.bounds)-side)/2,(CGRectGetHeight(host.bounds)-side)/2,side,side) device:nil];
            preview.paused=YES;preview.enableSetNeedsDisplay=NO;preview.autoResizeDrawable=NO;
            preview.backgroundColor=UIColor.blackColor;preview.userInteractionEnabled=NO;
            preview.autoresizingMask=UIViewAutoresizingFlexibleLeftMargin|UIViewAutoresizingFlexibleRightMargin|UIViewAutoresizingFlexibleTopMargin|UIViewAutoresizingFlexibleBottomMargin;
            [host addSubview:preview];owner.graphicsPreview=preview;
            PlatinumGraphicsOwnershipRun(preview,^BOOL{
                PlatinumProbeScene *s=weakSelf;
                return s&&s.graphicsRunning&&!s.graphicsCancelled&&s.foregroundActive&&!s.failed&&s.graphicsPreview.window!=nil;
            },^(NSDictionary *ownership){
                NSMutableDictionary *complete=[result mutableCopy];complete[@"attachment_ownership"]=ownership;
                complete[@"passed"]=@([result[@"passed"] boolValue]&&[ownership[@"passed"] boolValue]);
                exportResult(complete);
            });
        });
    });
}
- (void)memoryWarning:(NSNotification *)notification { (void)notification; if(self.graphicsRunning){self.graphicsCancelled=YES;[self.graphicsPreview removeFromSuperview];self.graphicsPreview=nil;} [self.schedulerProbe noteMemoryWarning];[self.metalProbe noteMemoryWarning]; }
- (void)cancelScheduler { [self.schedulerProbe cancel]; }
- (void)exportTiming { [self refreshTimingStatus]; [self writeTiming]; }
- (UIButton *)button:(NSString *)title action:(SEL)action {
    UIButton *b=[UIButton buttonWithType:UIButtonTypeSystem];
    [b setTitle:title forState:UIControlStateNormal];
    [b addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
    [b.heightAnchor constraintGreaterThanOrEqualToConstant:44].active=YES;
    return b;
}
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    (void)session;(void)options;
    if (![scene isKindOfClass:UIWindowScene.class]) return;
    self.rateIndex=1;
    self.window=[[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    UIViewController *vc=[UIViewController new]; vc.view.backgroundColor=UIColor.systemBackgroundColor;
    self.status=[UILabel new]; self.timingStatus=[UILabel new];
    self.schedulerStatus=[UILabel new]; self.schedulerStatus.text=@"Stage 1.3 — CPU scheduler benchmark ready";
    self.schedulerProbe=[PlatinumSchedulerProbe new];
    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(memoryWarning:) name:UIApplicationDidReceiveMemoryWarningNotification object:nil];
    for (UILabel *label in @[self.status,self.timingStatus,self.schedulerStatus]) {
        label.numberOfLines=0; label.font=[UIFont monospacedSystemFontOfSize:13 weight:UIFontWeightRegular];
    }
    UIScrollView *scroll=[UIScrollView new]; scroll.translatesAutoresizingMaskIntoConstraints=NO;
    [vc.view addSubview:scroll];
    UIStackView *stack=[[UIStackView alloc] initWithArrangedSubviews:@[
        [self button:@"Native Metal renderer" action:@selector(runMetal)],
        [self button:@"Phase 4 GPU shader fixtures" action:@selector(runGraphicsFixture)],
        self.schedulerStatus,[self button:@"Run CPU scheduler benchmark" action:@selector(runScheduler)],
        [self button:@"Run scene benchmark" action:@selector(runScene)],
        [self button:@"Run memory benchmark" action:@selector(runMemory)],
        [self button:@"Run final hardening checks" action:@selector(runHardening)],
        [self button:@"Cancel CPU benchmark" action:@selector(cancelScheduler)],
        self.timingStatus,[self button:@"Toggle World / Menu" action:@selector(toggleMode)],
        [self button:@"Cycle 30 / 60 / 120 Hz" action:@selector(cycleRate)],
        [self button:@"Hold callbacks 0.5 seconds" action:@selector(holdCallbacks)],
        [self button:@"Export timing log" action:@selector(exportTiming)],self.status]];
    stack.axis=UILayoutConstraintAxisVertical; stack.spacing=8; stack.translatesAutoresizingMaskIntoConstraints=NO;
    [scroll addSubview:stack];
    UILayoutGuide *safe=vc.view.safeAreaLayoutGuide,*content=scroll.contentLayoutGuide,*frame=scroll.frameLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
      [scroll.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor],
      [scroll.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor],
      [scroll.topAnchor constraintEqualToAnchor:safe.topAnchor],
      [scroll.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor],
      [stack.leadingAnchor constraintEqualToAnchor:content.leadingAnchor constant:16],
      [stack.trailingAnchor constraintEqualToAnchor:content.trailingAnchor constant:-16],
      [stack.topAnchor constraintEqualToAnchor:content.topAnchor constant:16],
      [stack.bottomAnchor constraintEqualToAnchor:content.bottomAnchor constant:-16],
      [stack.widthAnchor constraintEqualToAnchor:frame.widthAnchor constant:-32]
    ]];
    self.window.rootViewController=vc; [self.window makeKeyAndVisible];
    int32_t state=1;
    if (scene.activationState==UISceneActivationStateForegroundActive) state=0;
    else if (scene.activationState==UISceneActivationStateBackground) state=2;
    int32_t result=platinum_runtime_init(state); self.ownsRuntime=result>=0;
    [self report:@"connect" phase:result];
    if (self.ownsRuntime && !self.failed) {
        result=platinum_runtime_ready(); [self report:@"ready" phase:result];
        if (result==2 && !self.failed) {
            self.foregroundActive=YES;
            if ([self sampleNow]) [self startDisplay];
        }
    }
}
- (void)handle:(NSString *)name state:(int32_t)state {
    if (self.ownsRuntime && !self.failed) [self report:name phase:platinum_runtime_observe(state)];
}
- (void)sceneDidBecomeActive:(UIScene *)scene {
    (void)scene; [self handle:@"active" state:0];
    if (!self.failed && self.ownsRuntime) {
        if (!self.foregroundActive) {
            self.foregroundActive=YES;
            if (![self sampleNow]) return;
            [self startDisplay];
        }
        [self.metalProbe setForegroundActive:YES];
        [self writeTiming];
    }
}
- (void)sceneWillResignActive:(UIScene *)scene {
    (void)scene;
    if (self.foregroundActive && !self.failed) [self sampleNow];
    self.graphicsCancelled=YES; [self.graphicsPreview removeFromSuperview];self.graphicsPreview=nil; self.foregroundActive=NO; [self.metalProbe setForegroundActive:NO]; [self pauseDisplay]; [self handle:@"inactive" state:1];
}
- (void)sceneDidEnterBackground:(UIScene *)scene {
    (void)scene; self.graphicsCancelled=YES; [self.graphicsPreview removeFromSuperview];self.graphicsPreview=nil; self.foregroundActive=NO; [self.metalProbe setForegroundActive:NO]; [self pauseDisplay]; [self handle:@"background" state:2];
}
- (void)sceneWillEnterForeground:(UIScene *)scene { (void)scene; [self handle:@"foreground" state:1]; }
- (void)sceneDidDisconnect:(UIScene *)scene {
    [[NSNotificationCenter defaultCenter] removeObserver:self name:UIApplicationDidReceiveMemoryWarningNotification object:nil];
    (void)scene; self.graphicsCancelled=YES; [self.graphicsPreview removeFromSuperview];self.graphicsPreview=nil; self.foregroundActive=NO; [self.metalProbe setForegroundActive:NO]; [self pauseDisplay];
    [self.displayLink invalidate]; self.displayLink=nil;
    if (self.ownsRuntime) {
        [self report:@"disconnect/stop" phase:platinum_runtime_stop()];
        int32_t result=platinum_runtime_release();
        if (result<0) [self report:@"release" phase:result];
        self.ownsRuntime=NO;
    }
    self.window=nil;
}
@end

@interface PlatinumProbe : UIResponder <UIApplicationDelegate>
@end
@implementation PlatinumProbe
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)options {
    (void)app;(void)options;return YES;
}
- (UISceneConfiguration *)application:(UIApplication *)app configurationForConnectingSceneSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    (void)app;(void)options;
    UISceneConfiguration *config=[[UISceneConfiguration alloc] initWithName:@"PlatinumProbe" sessionRole:session.role];
    config.sceneClass=UIWindowScene.class; config.delegateClass=PlatinumProbeScene.class; return config;
}
@end
int main(int argc,char *argv[]) {
    @autoreleasepool { return UIApplicationMain(argc,argv,nil,NSStringFromClass(PlatinumProbe.class)); }
}
