#import "graphics_probe.h"
#import <Metal/Metal.h>
#import <math.h>
#import <stddef.h>
#import <stdint.h>

typedef struct {float center_half[4],sin_cos[2],rect[4],color[4];} PGParticle;
typedef struct {float row[4][4];} PGMatrix;
typedef struct {uint32_t joints[4];float weights[4];} PGInfluence;
typedef struct {float rows[4][4],origin[4],viewport[4];} PGView;
typedef struct {
    int32_t status;PGParticle particles[3];float basis[2][4];
    PGMatrix palette[4];PGInfluence influences[5];float positions[5][4],normals[5][4];
    PGView view;float particle_expected[24][4],skin_expected[10][4],math_expected[3][4];
} PGFixture;
_Static_assert(sizeof(PGParticle)==56 && sizeof(PGMatrix)==64 && sizeof(PGInfluence)==32 && sizeof(PGView)==96,"shader ABI");
_Static_assert(sizeof(PGFixture)==1468 && offsetof(PGFixture,particle_expected)==876,"Rust fixture ABI");
extern PGFixture platinum_graphics_fixture(void);

static NSDictionary *failure(NSString *where,NSString *message){
    return @{@"passed":@NO,@"stage":where,@"error":message?:@"unknown error"};
}
static NSDictionary *compare(id<MTLBuffer> output,const float *expected,NSUInteger count){
    const float *actual=output.contents;
    NSMutableArray *errors=[NSMutableArray array];NSUInteger failed=0;double worst=0;
    for(NSUInteger i=0;i<count;i++){
        double x=actual[i],y=expected[i],delta=fabs(x-y);
        double tolerance=2e-5+2e-5*fabs(y);
        if(isfinite(delta))worst=fmax(worst,delta);
        if(!isfinite(x)||!isfinite(y)||delta>tolerance){
            failed++;
            if(errors.count<8)[errors addObject:@{@"scalar":@(i),@"expected":@(y),@"actual":isfinite(x)?(id)@(x):@"nonfinite"}];
        }
    }
    return @{@"passed":@(failed==0),@"scalars":@(count),@"failed_scalars":@(failed),@"max_finite_abs_error":@(worst),@"first_mismatches":errors};
}
NSDictionary *PlatinumGraphicsFixtureRun(void){
    @autoreleasepool{
        PGFixture f=platinum_graphics_fixture();
        if(f.status!=0)return failure(@"cpu_reference",@"Rust fixture generation failed");
        id<MTLDevice> device=MTLCreateSystemDefaultDevice();
        if(!device)return failure(@"device",@"Metal unavailable");
        NSError *error=nil;id<MTLLibrary> library=nil;
        NSURL *compiled=[NSBundle.mainBundle URLForResource:@"graphics_reference" withExtension:@"metallib"];
        NSString *mode=compiled?@"offline_metallib":@"device_source";
        if(compiled)library=[device newLibraryWithURL:compiled error:&error];
        else{
            NSURL *url=[NSBundle.mainBundle URLForResource:@"graphics_reference" withExtension:@"metal"];
            if(!url)return failure(@"library",@"Shader fixture resource missing");
            NSString *source=[NSString stringWithContentsOfURL:url encoding:NSUTF8StringEncoding error:&error];
            if(!source)return failure(@"source",error.localizedDescription);
            MTLCompileOptions *options=[MTLCompileOptions new];
            options.fastMathEnabled=NO;
            library=[device newLibraryWithSource:source options:options error:&error];
        }
        if(!library)return failure(@"library",error.localizedDescription);
        id<MTLCommandQueue> queue=[device newCommandQueue];
        id<MTLCommandBuffer> command=[queue commandBuffer];
        if(!command)return failure(@"command",@"Command allocation failed");
        NSArray<NSString *> *names=@[@"pg4_particle_fixture",@"pg4_skin_fixture",@"pg4_math_fixture"];
        const NSUInteger lengths[]={sizeof(f.particle_expected),sizeof(f.skin_expected),sizeof(f.math_expected)};
        const NSUInteger counts[]={3,5,1};
        NSMutableArray<id<MTLBuffer>> *outputs=[NSMutableArray arrayWithCapacity:3];
        for(NSUInteger i=0;i<3;i++){
            id<MTLFunction> fn=[library newFunctionWithName:names[i]];
            if(!fn)return failure(@"function",names[i]);
            id<MTLComputePipelineState> pipeline=[device newComputePipelineStateWithFunction:fn error:&error];
            if(!pipeline)return failure(@"pipeline",error.localizedDescription);
            id<MTLBuffer> output=[device newBufferWithLength:lengths[i] options:MTLResourceStorageModeShared];
            if(!output)return failure(@"buffer",names[i]);
            // NaN sentinel: every unwritten scalar fails even if expected zero.
            for(NSUInteger k=0;k<lengths[i]/sizeof(float);k++)((float *)output.contents)[k]=NAN;
            [outputs addObject:output];
            id<MTLComputeCommandEncoder> encoder=[command computeCommandEncoder];
            if(!encoder)return failure(@"encoder",names[i]);
            [encoder setComputePipelineState:pipeline];
            if(i==0){
                uint32_t count=3;
                [encoder setBytes:f.particles length:sizeof(f.particles) atIndex:0];
                [encoder setBytes:f.basis length:sizeof(f.basis) atIndex:1];
                [encoder setBuffer:output offset:0 atIndex:2];
                [encoder setBytes:&count length:sizeof(count) atIndex:3];
            }else if(i==1){
                uint32_t limits[2]={5,4};
                [encoder setBytes:f.palette length:sizeof(f.palette) atIndex:0];
                [encoder setBytes:f.influences length:sizeof(f.influences) atIndex:1];
                [encoder setBytes:f.positions length:sizeof(f.positions) atIndex:2];
                [encoder setBytes:f.normals length:sizeof(f.normals) atIndex:3];
                [encoder setBuffer:output offset:0 atIndex:4];
                [encoder setBytes:limits length:sizeof(limits) atIndex:5];
            }else{
                [encoder setBytes:&f.view length:sizeof(f.view) atIndex:0];
                [encoder setBuffer:output offset:0 atIndex:1];
            }
            [encoder dispatchThreads:MTLSizeMake(counts[i],1,1) threadsPerThreadgroup:MTLSizeMake(MIN(counts[i],pipeline.maxTotalThreadsPerThreadgroup),1,1)];
            [encoder endEncoding];
        }
        [command commit];
        // This is the standalone worker, never the UI/render/game thread.
        // Shared buffers stay retained until the real terminal GPU status.
        [command waitUntilCompleted];
        if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"gpu",command.error.localizedDescription);
        NSDictionary *particles=compare(outputs[0],&f.particle_expected[0][0],24*4);
        NSDictionary *skin=compare(outputs[1],&f.skin_expected[0][0],10*4);
        NSDictionary *math=compare(outputs[2],&f.math_expected[0][0],3*4);
        double gpu=command.GPUEndTime-command.GPUStartTime;
        BOOL passed=[particles[@"passed"] boolValue]&&[skin[@"passed"] boolValue]&&[math[@"passed"] boolValue];
        return @{@"passed":@(passed),@"shader_library":mode,@"device":device.name?:@"unknown",@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"particle":particles,@"skinning":skin,@"lighting_environment_view":math,@"scope":@"isolated compute fixtures, not gameplay graphics parity"};
    }
}
