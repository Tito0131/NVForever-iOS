#import "graphics_probe.h"
#import <Metal/Metal.h>
#import <MetalKit/MetalKit.h>
#import <QuartzCore/CAMetalLayer.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stddef.h>
#import <stdint.h>
#import <string.h>
#import <stdlib.h>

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

typedef struct {float normal[4],tangent[4],texel[4],view[4],light[4],params[4],dfg[4];uint32_t flags[4];} PGSurfaceDetail;
typedef struct {int32_t status;PGSurfaceDetail inputs[8];float expected[16][4];} PGSurfaceDetailFixture;
_Static_assert(sizeof(PGSurfaceDetail)==128 && sizeof(PGSurfaceDetailFixture)==1284 && offsetof(PGSurfaceDetailFixture,expected)==1028,"surface detail fixture ABI");
extern PGSurfaceDetailFixture platinum_surface_detail_fixture(void);
static NSDictionary *surfaceDetail(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGSurfaceDetailFixture f=platinum_surface_detail_fixture();
    if(f.status!=0)return failure(@"surface_detail_cpu",@"Reference failed");
    id<MTLFunction> fn=[library newFunctionWithName:@"pg4_surface_detail_fixture"];NSError *error=nil;
    if(!fn)return failure(@"surface_detail_function",@"Missing shader");
    id<MTLComputePipelineState> pipeline=[device newComputePipelineStateWithFunction:fn error:&error];
    id<MTLBuffer> inbuf=[device newBufferWithBytes:f.inputs length:sizeof(f.inputs) options:MTLResourceStorageModeShared];
    id<MTLBuffer> outbuf=[device newBufferWithLength:sizeof(f.expected) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!pipeline||!inbuf||!outbuf||!command)return failure(@"surface_detail_resources",error.localizedDescription);
    memset(outbuf.contents,0xFF,outbuf.length);
    id<MTLComputeCommandEncoder> enc=[command computeCommandEncoder];if(!enc)return failure(@"surface_detail_encoder",@"Encoder unavailable");
    const uint32_t count=8;
    [enc setComputePipelineState:pipeline];[enc setBuffer:inbuf offset:0 atIndex:0];[enc setBuffer:outbuf offset:0 atIndex:1];[enc setBytes:&count length:sizeof(count) atIndex:2];
    [enc dispatchThreads:MTLSizeMake(count,1,1) threadsPerThreadgroup:MTLSizeMake(MIN(count,pipeline.maxTotalThreadsPerThreadgroup),1,1)];[enc endEncoding];
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"surface_detail_gpu",command.error.localizedDescription);
    NSMutableDictionary *result=[compare(outbuf,&f.expected[0][0],64) mutableCopy];
    result[@"cases"]=@8;result[@"scope"]=@"MikkTSpace sampled normal decode and dielectric display specular subexpressions with explicit DFG inputs; not texture binding or gameplay shading";
    return result;
}

typedef struct {
    int32_t status;PGParticle particles[3];uint8_t atlas[16];float clear[4];
    uint8_t expected[3][32*32*4];
} PGRasterFixture;
_Static_assert(sizeof(PGRasterFixture)==12492 && offsetof(PGRasterFixture,expected)==204,"particle raster fixture ABI");
extern PGRasterFixture platinum_particle_raster_fixture(void);
static NSDictionary *particleRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGRasterFixture f=platinum_particle_raster_fixture();
    if(f.status!=0)return failure(@"raster_cpu",@"Raster reference failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_particle_vertex"],fs=[library newFunctionWithName:@"pg4_particle_fragment"];
    if(!vs||!fs)return failure(@"raster_functions",@"Particle render functions missing");
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLTextureDescriptor *ad=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:2 height:2 mipmapped:NO];
    ad.storageMode=MTLStorageModeShared;ad.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> atlas=[device newTextureWithDescriptor:ad];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:3*imageBytes options:MTLResourceStorageModeShared];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;sd.sAddressMode=MTLSamplerAddressModeClampToEdge;sd.tAddressMode=MTLSamplerAddressModeClampToEdge;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=NO;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    if(!target||!depth||!atlas||!readback||!sampler||!depthState)return failure(@"raster_resources",@"Bounded particle attachment allocation failed");
    [atlas replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:f.atlas bytesPerRow:8];
    memset(readback.contents,0xCD,readback.length);
    const float basis[2][4]={{1,0,0,0},{0,1,0,0}};
    const PGView view={{{1,0,0,0},{0,1,0,0},{0,0,1,0},{0,0,0,1}},{0,0,0,0},{0,0,32,32}};
    id<MTLBuffer> instances=[device newBufferWithBytes:f.particles length:sizeof(f.particles) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!instances||!command)return failure(@"raster_command",@"Particle command allocation failed");
    for(uint32_t mode=0;mode<3;mode++){
        NSError *error=nil;MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];
        pd.vertexFunction=vs;pd.fragmentFunction=fs;pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
        MTLRenderPipelineColorAttachmentDescriptor *ca=pd.colorAttachments[0];ca.pixelFormat=MTLPixelFormatRGBA8Unorm;ca.blendingEnabled=YES;
        ca.rgbBlendOperation=MTLBlendOperationAdd;ca.alphaBlendOperation=MTLBlendOperationAdd;
        ca.sourceRGBBlendFactor=mode==0?MTLBlendFactorSourceAlpha:mode==1?MTLBlendFactorOne:MTLBlendFactorDestinationColor;
        ca.destinationRGBBlendFactor=MTLBlendFactorOneMinusSourceAlpha;
        ca.sourceAlphaBlendFactor=MTLBlendFactorOne;ca.destinationAlphaBlendFactor=MTLBlendFactorOneMinusSourceAlpha;
        id<MTLRenderPipelineState> pipeline=[device newRenderPipelineStateWithDescriptor:pd error:&error];
        if(!pipeline)return failure(@"raster_pipeline",error.localizedDescription);
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(f.clear[0],f.clear[1],f.clear[2],f.clear[3]);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0.5;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"raster_encoder",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipeline];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:instances offset:0 atIndex:0];[enc setVertexBytes:basis length:sizeof(basis) atIndex:1];[enc setVertexBytes:&view length:sizeof(view) atIndex:2];
        [enc setFragmentTexture:atlas atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];[enc setFragmentBytes:&mode length:sizeof(mode) atIndex:0];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6 instanceCount:3];[enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"raster_blit",@"Readback encoder unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;
    NSArray *names=@[@"alpha",@"additive",@"multiply"];
    for(NSUInteger mode=0;mode<3;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger failed=0,worst=0,changed=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            BOOL bad=NO;const uint8_t *px=actual+y*row+x*4;const uint8_t *expected=f.expected[mode]+(y*32+x)*4;
            if(memcmp(px,(const uint8_t[]){32,64,96,255},4)!=0)changed++;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        passed&=failed==0;
        [reports addObject:@{@"mode":names[mode],@"pixels":@1024,@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"changed_pixels":@(changed),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"pixels":@3072,@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"modes":reports,@"instance_payload_bytes":@168,@"legacy_expanded_payload_bytes":@648,@"depth":@"reverse_z_greater_equal_no_write",@"scope":@"linear RGBA8 nearest synthetic atlas; no game material or HDR parity"};
}


typedef struct {float world[3][4],normal[3][4],orientation[4];} PGRigidInstance;
typedef struct {
    int32_t status;PGView view;PGRigidInstance instances[2];
    uint8_t vertices[192],indices[6],pad[2];
    uint8_t expected[4][32*32*4],compare_mask[32*32];
} PGRigidRasterFixture;
_Static_assert(sizeof(PGRigidInstance)==112 && sizeof(PGRigidRasterFixture)==17932 &&
               offsetof(PGRigidRasterFixture,vertices)==324 && offsetof(PGRigidRasterFixture,expected)==524 &&
               offsetof(PGRigidRasterFixture,compare_mask)==16908,"rigid fixture ABI");
extern PGRigidRasterFixture platinum_rigid_raster_fixture(void);
static NSDictionary *rigidRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGRigidRasterFixture f=platinum_rigid_raster_fixture();
    if(f.status!=0)return failure(@"rigid_raster_cpu",@"CPU rigid fixture failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_rigid_vertex"],fs=[library newFunctionWithName:@"pg4_rigid_fixture_fragment"];
    if(!vs||!fs)return failure(@"rigid_raster_functions",@"Rigid render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=vs;pd.fragmentFunction=fs;
    pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> pipe=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!pipe)return failure(@"rigid_raster_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:4*imageBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> vertices=[device newBufferWithBytes:f.vertices length:sizeof(f.vertices) options:MTLResourceStorageModeShared];
    id<MTLBuffer> indices=[device newBufferWithBytes:f.indices length:sizeof(f.indices) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!target||!depth||!depthState||!readback||!vertices||!indices||!command)return failure(@"rigid_raster_resources",@"Bounded allocation failed");
    memset(readback.contents,0xCD,readback.length);
    for(uint32_t mode=0;mode<4;mode++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"rigid_raster_encoder",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipe];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:vertices offset:0 atIndex:0];[enc setVertexBytes:&f.view length:sizeof(f.view) atIndex:1];
        [enc setVertexBytes:f.instances length:sizeof(f.instances) atIndex:2];[enc setFragmentBytes:&mode length:sizeof(mode) atIndex:0];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0 instanceCount:2];[enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"rigid_raster_blit",@"Readback unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"rigid_raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;NSUInteger total=0;
    NSArray *names=@[@"normal_and_orientation",@"tangent_and_orientation",@"uv_and_relative_z",@"vertex_color"];
    for(NSUInteger mode=0;mode<4;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger tested=0,failed=0,worst=0,covered=0,expectedCovered=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger at=y*32+x;if(!f.compare_mask[at])continue;
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+at*4;
            tested++;covered+=px[3]!=0;expectedCovered+=expected[3]!=0;BOOL bad=NO;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        total+=tested;passed&=tested>=960&&expectedCovered>=50&&covered==expectedCovered&&failed==0;
        [reports addObject:@{@"mode":names[mode],@"compared_pixels":@(tested),@"edge_exclusions":@(1024-tested),@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"covered":@(covered),@"expected_covered":@(expectedCovered),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"compared_pixels":@(total),@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"modes":reports,@"vertex_bytes":@192,@"index_bytes":@6,@"instance_bytes":@224,@"geometry_reused":@YES,@"scope":@"synthetic indexed static ABI and rigid transforms, not gameplay material parity"};
}

typedef struct {float base[4],emissive[4],parameters[4],uv_rows[2][4],emissive_rule[4];uint32_t flags[4];} PGMaterial;
typedef struct {
    int32_t status;PGView view;PGRigidInstance instances[2];
    uint8_t vertices[192],indices[6],pad[2],atlas[16];
    PGMaterial materials[5];
    uint8_t expected[4][32*32*4],compare_mask[32*32];
    uint32_t masked_holes,revealed_far,cutoff_equal;
} PGMaterialRasterFixture;
_Static_assert(sizeof(PGMaterial)==112 && sizeof(PGMaterialRasterFixture)==18520 &&
    offsetof(PGMaterialRasterFixture,materials)==540 && offsetof(PGMaterialRasterFixture,expected)==1100 &&
    offsetof(PGMaterialRasterFixture,compare_mask)==17484,"material fixture ABI");
extern PGMaterialRasterFixture platinum_material_raster_fixture(void);
static NSDictionary *materialRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGMaterialRasterFixture f=platinum_material_raster_fixture();
    if(f.status!=0)return failure(@"material_raster_cpu",@"CPU rigid fixture failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_rigid_vertex"],fs=[library newFunctionWithName:@"pg4_material_prelight"];
    if(!vs||!fs)return failure(@"material_raster_functions",@"Material render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=vs;pd.fragmentFunction=fs;
    pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> pipe=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!pipe)return failure(@"material_raster_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:4*imageBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> vertices=[device newBufferWithBytes:f.vertices length:sizeof(f.vertices) options:MTLResourceStorageModeShared];
    id<MTLBuffer> indices=[device newBufferWithBytes:f.indices length:sizeof(f.indices) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!target||!depth||!depthState||!readback||!vertices||!indices||!command)return failure(@"material_raster_resources",@"Bounded allocation failed");
    MTLTextureDescriptor *atlasDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm_sRGB width:2 height:2 mipmapped:NO];
    atlasDesc.storageMode=MTLStorageModeShared;atlasDesc.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> atlas=[device newTextureWithDescriptor:atlasDesc];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;sd.mipFilter=MTLSamplerMipFilterNotMipmapped;
    sd.sAddressMode=MTLSamplerAddressModeRepeat;sd.tAddressMode=MTLSamplerAddressModeRepeat;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    if(!atlas||!sampler)return failure(@"material_raster_texture",@"sRGB texture or sampler unavailable");
    [atlas replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:f.atlas bytesPerRow:8];
    memset(readback.contents,0xCD,readback.length);
    for(uint32_t mode=0;mode<4;mode++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"material_raster_encoder",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipe];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:vertices offset:0 atIndex:0];[enc setVertexBytes:&f.view length:sizeof(f.view) atIndex:1];
        [enc setFragmentTexture:atlas atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];
        // Near first: a discarded fragment must leave depth untouched so the
        // later farther draw can fill the hole.
        [enc setVertexBytes:&f.instances[0] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[mode] length:sizeof(PGMaterial) atIndex:0];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc setVertexBytes:&f.instances[1] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[4] length:sizeof(PGMaterial) atIndex:0];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"material_raster_blit",@"Readback unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"material_raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;NSUInteger total=0;
    NSArray *names=@[@"opaque_srgb",@"masked_srgb",@"no_map_opaque",@"unsupported_discard"];
    for(NSUInteger mode=0;mode<4;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger tested=0,failed=0,worst=0,covered=0,expectedCovered=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger at=y*32+x;if(!f.compare_mask[at])continue;
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+at*4;
            tested++;covered+=px[3]!=0;expectedCovered+=expected[3]!=0;BOOL bad=NO;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        total+=tested;passed&=tested>=940&&expectedCovered>=50&&covered==expectedCovered&&failed==0;
        [reports addObject:@{@"mode":names[mode],@"compared_pixels":@(tested),@"edge_exclusions":@(1024-tested),@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"covered":@(covered),@"expected_covered":@(expectedCovered),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"compared_pixels":@(total),@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"modes":reports,@"vertex_bytes":@192,@"index_bytes":@6,@"instance_bytes":@224,@"geometry_reused":@YES,@"masked_holes":@(f.masked_holes),@"revealed_far":@(f.revealed_far),@"cutoff_equal":@(f.cutoff_equal),@"scope":@"synthetic sRGB nearest-repeat diffuse, UV transform, alpha and reverse-Z; not live sampler or full shading parity"};
}

typedef struct {float position_range[4],direction_kind[4],color[4],cone[4];uint32_t flags[4];} PGSceneLight;
typedef struct {float ambient_exposure[4];uint32_t counts[4];} PGLightHeader;
typedef struct {PGMaterialRasterFixture material;PGLightHeader headers[4];PGSceneLight lights[3];} PGLitRasterFixture;
_Static_assert(sizeof(PGSceneLight)==80 && sizeof(PGLightHeader)==32 && sizeof(PGLitRasterFixture)==18888 &&
    offsetof(PGLitRasterFixture,headers)==18520 && offsetof(PGLitRasterFixture,lights)==18648,"lit fixture ABI");
extern PGLitRasterFixture platinum_lit_raster_fixture(void);
static NSDictionary *litRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGLitRasterFixture lit=platinum_lit_raster_fixture();
    PGMaterialRasterFixture f=lit.material;
    if(f.status!=0)return failure(@"lit_raster_cpu",@"CPU rigid fixture failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_rigid_vertex"],fs=[library newFunctionWithName:@"pg4_material_display_diffuse"];
    if(!vs||!fs)return failure(@"lit_raster_functions",@"Material render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=vs;pd.fragmentFunction=fs;
    pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> pipe=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!pipe)return failure(@"lit_raster_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:4*imageBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> vertices=[device newBufferWithBytes:f.vertices length:sizeof(f.vertices) options:MTLResourceStorageModeShared];
    id<MTLBuffer> indices=[device newBufferWithBytes:f.indices length:sizeof(f.indices) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!target||!depth||!depthState||!readback||!vertices||!indices||!command)return failure(@"lit_raster_resources",@"Bounded allocation failed");
    MTLTextureDescriptor *atlasDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm_sRGB width:2 height:2 mipmapped:NO];
    atlasDesc.storageMode=MTLStorageModeShared;atlasDesc.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> atlas=[device newTextureWithDescriptor:atlasDesc];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;sd.mipFilter=MTLSamplerMipFilterNotMipmapped;
    sd.sAddressMode=MTLSamplerAddressModeRepeat;sd.tAddressMode=MTLSamplerAddressModeRepeat;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    if(!atlas||!sampler)return failure(@"lit_raster_texture",@"sRGB texture or sampler unavailable");
    [atlas replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:f.atlas bytesPerRow:8];
    memset(readback.contents,0xCD,readback.length);
    for(uint32_t mode=0;mode<4;mode++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"lit_raster_encoder",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipe];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:vertices offset:0 atIndex:0];[enc setVertexBytes:&f.view length:sizeof(f.view) atIndex:1];
        [enc setFragmentTexture:atlas atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];
        [enc setFragmentBytes:&lit.headers[mode] length:sizeof(PGLightHeader) atIndex:1];
        [enc setFragmentBytes:lit.lights length:sizeof(lit.lights) atIndex:2];
        // Near first: a discarded fragment must leave depth untouched so the
        // later farther draw can fill the hole.
        [enc setVertexBytes:&f.instances[0] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[mode] length:sizeof(PGMaterial) atIndex:0];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc setVertexBytes:&f.instances[1] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[4] length:sizeof(PGMaterial) atIndex:0];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"lit_raster_blit",@"Readback unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"lit_raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;NSUInteger total=0;
    NSArray *names=@[@"directional_exposure_0_8",@"masked_point_spot_exposure_1_25",@"unlit_foreground",@"unsupported_discard"];
    for(NSUInteger mode=0;mode<4;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger tested=0,failed=0,worst=0,covered=0,expectedCovered=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger at=y*32+x;if(!f.compare_mask[at])continue;
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+at*4;
            tested++;covered+=px[3]!=0;expectedCovered+=expected[3]!=0;BOOL bad=NO;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        total+=tested;passed&=tested>=940&&expectedCovered>=50&&covered==expectedCovered&&failed==0;
        [reports addObject:@{@"mode":names[mode],@"compared_pixels":@(tested),@"edge_exclusions":@(1024-tested),@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"covered":@(covered),@"expected_covered":@(expectedCovered),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"compared_pixels":@(total),@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"modes":reports,@"vertex_bytes":@192,@"index_bytes":@6,@"instance_bytes":@224,@"geometry_reused":@YES,@"masked_holes":@(f.masked_holes),@"revealed_far":@(f.revealed_far),@"cutoff_equal":@(f.cutoff_equal),@"scope":@"synthetic indexed material plus exposure-scaled ambient, directional, point and spot diffuse; no shadow or final gameplay shading parity"};
}

typedef struct {uint32_t flags[4];float dfg[4];} PGDetailUniform;
typedef struct {PGLitRasterFixture lit;uint8_t normal_atlas[16];PGDetailUniform detail[5];} PGDetailRasterFixture;
_Static_assert(sizeof(PGDetailUniform)==32 && sizeof(PGDetailRasterFixture)==19064 &&
    offsetof(PGDetailRasterFixture,detail)==18904,"detail raster ABI");
extern PGDetailRasterFixture platinum_detail_raster_fixture(void);
static NSDictionary *detailRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGDetailRasterFixture detail=platinum_detail_raster_fixture();
    PGLitRasterFixture lit=detail.lit;
    PGMaterialRasterFixture f=lit.material;
    if(f.status!=0)return failure(@"detail_raster_cpu",@"CPU rigid fixture failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_rigid_vertex"],fs=[library newFunctionWithName:@"pg4_material_display_detail"];
    if(!vs||!fs)return failure(@"detail_raster_functions",@"Material render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=vs;pd.fragmentFunction=fs;
    pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> pipe=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!pipe)return failure(@"detail_raster_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:4*imageBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> vertices=[device newBufferWithBytes:f.vertices length:sizeof(f.vertices) options:MTLResourceStorageModeShared];
    id<MTLBuffer> indices=[device newBufferWithBytes:f.indices length:sizeof(f.indices) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!target||!depth||!depthState||!readback||!vertices||!indices||!command)return failure(@"detail_raster_resources",@"Bounded allocation failed");
    MTLTextureDescriptor *atlasDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm_sRGB width:2 height:2 mipmapped:NO];
    atlasDesc.storageMode=MTLStorageModeShared;atlasDesc.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> atlas=[device newTextureWithDescriptor:atlasDesc];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;sd.mipFilter=MTLSamplerMipFilterNotMipmapped;
    sd.sAddressMode=MTLSamplerAddressModeRepeat;sd.tAddressMode=MTLSamplerAddressModeRepeat;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    if(!atlas||!sampler)return failure(@"detail_raster_texture",@"sRGB texture or sampler unavailable");
    [atlas replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:f.atlas bytesPerRow:8];
    MTLTextureDescriptor *normalDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:2 height:2 mipmapped:NO];
    normalDesc.storageMode=MTLStorageModeShared;normalDesc.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> normal=[device newTextureWithDescriptor:normalDesc];
    if(!normal)return failure(@"detail_raster_normal",@"Linear normal texture unavailable");
    [normal replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:detail.normal_atlas bytesPerRow:8];
    memset(readback.contents,0xCD,readback.length);
    for(uint32_t mode=0;mode<4;mode++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"detail_raster_encoder",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipe];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:vertices offset:0 atIndex:0];[enc setVertexBytes:&f.view length:sizeof(f.view) atIndex:1];
        [enc setFragmentTexture:atlas atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];
        [enc setFragmentBytes:&lit.headers[mode] length:sizeof(PGLightHeader) atIndex:1];
        [enc setFragmentBytes:lit.lights length:sizeof(lit.lights) atIndex:2];
        [enc setFragmentTexture:normal atIndex:1];[enc setFragmentSamplerState:sampler atIndex:1];
        // Near first: a discarded fragment must leave depth untouched so the
        // later farther draw can fill the hole.
        [enc setVertexBytes:&f.instances[0] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[mode] length:sizeof(PGMaterial) atIndex:0];
        [enc setFragmentBytes:&detail.detail[mode] length:sizeof(PGDetailUniform) atIndex:3];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc setVertexBytes:&f.instances[1] length:sizeof(PGRigidInstance) atIndex:2];
        [enc setFragmentBytes:&f.materials[4] length:sizeof(PGMaterial) atIndex:0];
        [enc setFragmentBytes:&detail.detail[4] length:sizeof(PGDetailUniform) atIndex:3];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        [enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"detail_raster_blit",@"Readback unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"detail_raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;NSUInteger total=0;
    NSArray *names=@[@"rgb_normal_directional_specular",@"xy_normal_alpha_masked_specular",@"unlit_foreground",@"unbound_normal_discard"];
    for(NSUInteger mode=0;mode<4;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger tested=0,failed=0,worst=0,covered=0,expectedCovered=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger at=y*32+x;if(!f.compare_mask[at])continue;
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+at*4;
            tested++;covered+=px[3]!=0;expectedCovered+=expected[3]!=0;BOOL bad=NO;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        total+=tested;passed&=tested>=940&&expectedCovered>=50&&covered==expectedCovered&&failed==0;
        [reports addObject:@{@"mode":names[mode],@"compared_pixels":@(tested),@"edge_exclusions":@(1024-tested),@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"covered":@(covered),@"expected_covered":@(expectedCovered),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"compared_pixels":@(total),@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"modes":reports,@"vertex_bytes":@192,@"index_bytes":@6,@"instance_bytes":@224,@"geometry_reused":@YES,@"masked_holes":@(f.masked_holes),@"revealed_far":@(f.revealed_far),@"cutoff_equal":@(f.cutoff_equal),@"normal_texture_bytes":@16,@"scope":@"synthetic linear RGB and XY normal sampling, diffuse and directional dielectric specular with explicit DFG; local specular and live gameplay bindings excluded"};
}

typedef struct {
    int32_t status;PGMatrix palettes[2][2];PGInfluence influences[6];
    float positions[6][4],normals[6][4];PGView view;
    uint8_t expected[2][32*32*4],compare_mask[2][32*32];
} PGSkinRasterFixture;
_Static_assert(sizeof(PGSkinRasterFixture)==10980 && offsetof(PGSkinRasterFixture,expected)==740 && offsetof(PGSkinRasterFixture,compare_mask)==8932,"skin raster fixture ABI");
extern PGSkinRasterFixture platinum_skin_raster_fixture(void);
static NSDictionary *skinRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGSkinRasterFixture f=platinum_skin_raster_fixture();
    if(f.status!=0)return failure(@"skin_raster_cpu",@"CPU posed raster failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_skin_vertex"],fs=[library newFunctionWithName:@"pg4_skin_normal_fragment"];
    if(!vs||!fs)return failure(@"skin_raster_functions",@"Skin render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];
    pd.vertexFunction=vs;pd.fragmentFunction=fs;pd.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
    pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> pipeline=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!pipeline)return failure(@"skin_raster_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> depth=[device newTextureWithDescriptor:dd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depthState=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:2*imageBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> positions=[device newBufferWithBytes:f.positions length:sizeof(f.positions) options:MTLResourceStorageModeShared];
    id<MTLBuffer> normals=[device newBufferWithBytes:f.normals length:sizeof(f.normals) options:MTLResourceStorageModeShared];
    id<MTLBuffer> influences=[device newBufferWithBytes:f.influences length:sizeof(f.influences) options:MTLResourceStorageModeShared];
    const uint16_t indices[6]={0,1,2,3,4,5};
    id<MTLBuffer> index=[device newBufferWithBytes:indices length:sizeof(indices) options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!target||!depth||!depthState||!readback||!positions||!normals||!influences||!index||!command)return failure(@"skin_raster_resources",@"Bounded attachment or geometry allocation failed");
    memset(readback.contents,0xCD,readback.length);
    const uint32_t paletteCount=2;
    for(NSUInteger frame=0;frame<2;frame++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,1);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"skin_raster_encoder",@"Skin render encoder unavailable");
        [enc setRenderPipelineState:pipeline];[enc setDepthStencilState:depthState];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBuffer:positions offset:0 atIndex:0];[enc setVertexBuffer:normals offset:0 atIndex:1];[enc setVertexBuffer:influences offset:0 atIndex:2];
        [enc setVertexBytes:f.palettes[frame] length:sizeof(f.palettes[frame]) atIndex:3];[enc setVertexBytes:&f.view length:sizeof(f.view) atIndex:4];[enc setVertexBytes:&paletteCount length:sizeof(paletteCount) atIndex:5];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:6 indexType:MTLIndexTypeUInt16 indexBuffer:index indexBufferOffset:0];[enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"skin_raster_blit",@"Skin readback unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:frame*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"skin_raster_gpu",command.error.localizedDescription);
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;NSUInteger total=0;
    for(NSUInteger frame=0;frame<2;frame++){
        const uint8_t *actual=(const uint8_t *)readback.contents+frame*imageBytes;
        NSUInteger tested=0,failed=0,worst=0,covered=0,expectedCovered=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger at=y*32+x;if(!f.compare_mask[frame][at])continue;
            tested++;BOOL bad=NO;const uint8_t *px=actual+y*row+x*4;const uint8_t *expected=f.expected[frame]+at*4;
            const uint8_t black[]={0,0,0,255};
            covered+=memcmp(px,black,4)!=0;expectedCovered+=memcmp(expected,black,4)!=0;
            for(NSUInteger c=0;c<4;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        total+=tested;passed&=failed==0&&tested>980&&expectedCovered>200&&covered==expectedCovered;
        [reports addObject:@{@"pose":@(frame),@"compared_pixels":@(tested),@"edge_exclusions":@(1024-tested),@"failed_pixels":@(failed),@"max_channel_error":@(worst),@"covered":@(covered),@"expected_covered":@(expectedCovered),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"compared_pixels":@(total),@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"poses":reports,@"palette_bytes_per_pose":@(sizeof(f.palettes[0])),@"geometry_reused":@YES,@"scope":@"indexed opaque skinning and interpolated normal visualization, not complete character rendering"};
}


typedef struct {int32_t status;float caster[2][4],params[9][4];uint8_t expected[2][32*32*4];} PGLightRasterFixture;
_Static_assert(sizeof(PGLightRasterFixture)==8372 && offsetof(PGLightRasterFixture,expected)==180,"light raster ABI");
extern PGLightRasterFixture platinum_light_raster_fixture(void);
static NSDictionary *lightRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGLightRasterFixture f=platinum_light_raster_fixture();
    if(f.status!=0)return failure(@"light_raster_cpu",@"CPU light/shadow reference failed");
    id<MTLFunction> caster=[library newFunctionWithName:@"pg4_shadow_caster"];
    id<MTLFunction> receiver=[library newFunctionWithName:@"pg4_light_receiver"],fragment=[library newFunctionWithName:@"pg4_light_fragment"];
    if(!caster||!receiver||!fragment)return failure(@"light_raster_functions",@"Light or shadow render function missing");
    NSError *error=nil;
    MTLRenderPipelineDescriptor *sp=[MTLRenderPipelineDescriptor new];sp.vertexFunction=caster;sp.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
    id<MTLRenderPipelineState> shadowPipeline=[device newRenderPipelineStateWithDescriptor:sp error:&error];
    if(!shadowPipeline)return failure(@"shadow_pipeline",error.localizedDescription);
    MTLRenderPipelineDescriptor *lp=[MTLRenderPipelineDescriptor new];lp.vertexFunction=receiver;lp.fragmentFunction=fragment;lp.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState> lightPipeline=[device newRenderPipelineStateWithDescriptor:lp error:&error];
    if(!lightPipeline)return failure(@"light_pipeline",error.localizedDescription);
    MTLTextureDescriptor *sd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    sd.storageMode=MTLStorageModePrivate;sd.usage=MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead;
    id<MTLTexture> shadow=[device newTextureWithDescriptor:sd];
    MTLTextureDescriptor *cd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    cd.storageMode=MTLStorageModePrivate;cd.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> color=[device newTextureWithDescriptor:cd];
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> depth=[device newDepthStencilStateWithDescriptor:ds];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:2*imageBytes options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!shadow||!color||!depth||!readback||!command)return failure(@"light_resources",@"Bounded light/shadow resources unavailable");
    memset(readback.contents,0xCD,readback.length);
    for(NSUInteger frame=0;frame<2;frame++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.depthAttachment.texture=shadow;pass.depthAttachment.clearDepth=0;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"shadow_encode",@"Depth-only encoder unavailable");
        [enc setRenderPipelineState:shadowPipeline];[enc setDepthStencilState:depth];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBytes:f.caster[frame] length:sizeof(f.caster[frame]) atIndex:0];[enc setVertexBytes:&f.params[8][2] length:sizeof(float) atIndex:1];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6];[enc endEncoding];
        // Both encoders share one tracked private texture. Store depth only
        // because the following receiver must sample it; no CPU shadow readback.
        pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=color;pass.colorAttachments[0].loadAction=MTLLoadActionDontCare;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"light_encode",@"Receiver encoder unavailable");
        [enc setRenderPipelineState:lightPipeline];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBytes:f.params length:sizeof(f.params) atIndex:0];[enc setFragmentBytes:f.params length:sizeof(f.params) atIndex:0];[enc setFragmentTexture:shadow atIndex:0];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"light_blit",@"Receiver readback unavailable");
        [blit copyFromTexture:color sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:frame*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"light_gpu",command.error.localizedDescription);
    BOOL passed=YES;NSMutableArray *reports=[NSMutableArray array];NSUInteger changedMask=0;
    const uint8_t *first=readback.contents;
    const uint8_t *second=first+imageBytes;
    for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++)changedMask+=first[y*row+x*4+3]!=second[y*row+x*4+3];
    for(NSUInteger frame=0;frame<2;frame++){
        const uint8_t *actual=first+frame*imageBytes;
        NSUInteger failed=0,worst=0,shadowed=0,maskErrors=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[frame]+(y*32+x)*4;
            BOOL bad=px[3]!=expected[3];maskErrors+=bad;shadowed+=px[3]==0;
            for(NSUInteger c=0;c<3;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        passed&=failed==0&&shadowed==128;
        [reports addObject:@{@"frame":@(frame),@"pixels":@1024,@"failed_pixels":@(failed),@"max_rgb_error":@(worst),@"shadow_mask_errors":@(maskErrors),@"shadowed_pixels":@(shadowed),@"expected_shadowed_pixels":@128,@"first_mismatches":errors}];
    }
    passed&=changedMask==256;
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"pixels":@2048,@"channel_tolerance":@2,@"shadow_mask_tolerance":@0,@"changed_mask_pixels":@(changedMask),@"expected_changed_mask_pixels":@256,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"frames":reports,@"depth_map_reused":@YES,@"scope":@"orthographic hard directional shadow and display diffuse with one point and spot light; diagnostic alpha is visibility"};
}


typedef struct {int32_t status;float params[7][4];uint8_t expected[2][32*32*4];} PGWaterRasterFixture;
_Static_assert(sizeof(PGWaterRasterFixture)==8308 && offsetof(PGWaterRasterFixture,expected)==116,"water raster ABI");
extern PGWaterRasterFixture platinum_water_raster_fixture(void);
static NSDictionary *waterRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGWaterRasterFixture f=platinum_water_raster_fixture();
    if(f.status!=0)return failure(@"water_cpu",@"Water reference failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_screen_vertex"],src=[library newFunctionWithName:@"pg4_water_source"],fs=[library newFunctionWithName:@"pg4_water_composite"];
    if(!vs||!src||!fs)return failure(@"water_functions",@"Water render functions missing");
    MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=vs;pd.fragmentFunction=src;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    NSError *error=nil;id<MTLRenderPipelineState> sourcePipeline=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!sourcePipeline)return failure(@"water_source_pipeline",error.localizedDescription);
    pd.fragmentFunction=fs;id<MTLRenderPipelineState> composite=[device newRenderPipelineStateWithDescriptor:pd error:&error];
    if(!composite)return failure(@"water_composite_pipeline",error.localizedDescription);
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> scene=[device newTextureWithDescriptor:td];
    td.usage=MTLTextureUsageShaderRead;id<MTLTexture> snapshot=[device newTextureWithDescriptor:td];
    td.usage=MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead;id<MTLTexture> mirror=[device newTextureWithDescriptor:td];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:2*imageBytes options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!scene||!snapshot||!mirror||!readback||!command)return failure(@"water_resources",@"Bounded attachments unavailable");
    memset(readback.contents,0xCD,readback.length);
    // Produce a distinct reflection image and opaque scene once, then
    // snapshot the opaque scene before overwriting the scene attachment.
    for(uint32_t kind=0;kind<2;kind++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=kind==0?scene:mirror;pass.colorAttachments[0].loadAction=MTLLoadActionDontCare;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"water_source_encode",@"Source encoder unavailable");
        [enc setRenderPipelineState:sourcePipeline];[enc setFragmentBytes:&kind length:sizeof(kind) atIndex:0];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];
    }
    id<MTLBlitCommandEncoder> copy=[command blitCommandEncoder];if(!copy)return failure(@"water_snapshot",@"Snapshot encoder unavailable");
    [copy copyFromTexture:scene sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toTexture:snapshot destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];[copy endEncoding];
    for(uint32_t mode=0;mode<2;mode++){
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=scene;pass.colorAttachments[0].loadAction=MTLLoadActionDontCare;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"water_composite_encode",@"Composite encoder unavailable");
        [enc setRenderPipelineState:composite];[enc setFragmentBytes:f.params length:sizeof(f.params) atIndex:0];[enc setFragmentBytes:&mode length:sizeof(mode) atIndex:1];
        [enc setFragmentTexture:snapshot atIndex:0];[enc setFragmentTexture:mirror atIndex:1];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"water_blit",@"Composite readback unavailable");
        [blit copyFromTexture:scene sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"water_gpu",command.error.localizedDescription);
    BOOL passed=YES;NSMutableArray *reports=[NSMutableArray array];NSArray *names=@[@"above_water",@"underwater"];
    for(NSUInteger mode=0;mode<2;mode++){
        const uint8_t *actual=(const uint8_t *)readback.contents+mode*imageBytes;
        NSUInteger failed=0,worst=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+(y*32+x)*4;
            BOOL bad=px[3]!=255;
            for(NSUInteger c=0;c<3;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        passed&=failed==0;
        [reports addObject:@{@"mode":names[mode],@"pixels":@1024,@"failed_pixels":@(failed),@"max_rgb_error":@(worst),@"first_mismatches":errors}];
    }
    double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"pixels":@2048,@"channel_tolerance":@2,@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"opaque_snapshot_copies":@1,@"private_color_attachments":@3,@"modes":reports,@"scope":@"synthetic linear RGBA8 opaque and mirror raster, refraction, water body, Fresnel, fog and composition; not full water rendering"};
}


typedef struct {int32_t status;float params[4];uint8_t expected[2][32*32*4];} PGPostRasterFixture;
_Static_assert(sizeof(PGPostRasterFixture)==8212 && offsetof(PGPostRasterFixture,expected)==20,"post raster ABI");
extern PGPostRasterFixture platinum_post_raster_fixture(void);
static id<MTLTexture> postTexture(id<MTLDevice> device,NSUInteger size,MTLPixelFormat format){
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format width:size height:size mipmapped:NO];
    d.storageMode=MTLStorageModePrivate;d.usage=MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead;
    return [device newTextureWithDescriptor:d];
}
static BOOL postPass(id<MTLCommandBuffer> command,id<MTLRenderPipelineState> pipeline,id<MTLTexture> target,id<MTLTexture> input,id<MTLTexture> second,const void *params,NSUInteger bytes){
    if(!target||target==input||target==second)return NO;
    MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionDontCare;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
    id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];if(!enc)return NO;
    [enc setRenderPipelineState:pipeline];
    if(input)[enc setFragmentTexture:input atIndex:0];if(second)[enc setFragmentTexture:second atIndex:1];
    if(bytes)[enc setFragmentBytes:params length:bytes atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];return YES;
}
static NSDictionary *postRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library){
    PGPostRasterFixture f=platinum_post_raster_fixture();if(f.status!=0)return failure(@"post_cpu",@"HDR/post reference failed");
    id<MTLFunction> vs=[library newFunctionWithName:@"pg4_screen_vertex"];if(!vs)return failure(@"post_functions",@"Fullscreen vertex missing");
    NSArray *names=@[@"pg4_hdr_source",@"pg4_hdr_bright",@"pg4_hdr_blur",@"pg4_hdr_resolve",@"pg4_ldr_sharpen"];
    NSMutableArray<id<MTLRenderPipelineState>> *p=[NSMutableArray arrayWithCapacity:5];
    for(NSUInteger i=0;i<5;i++){
        id<MTLFunction> fs=[library newFunctionWithName:names[i]];if(!fs)return failure(@"post_functions",names[i]);
        MTLRenderPipelineDescriptor *d=[MTLRenderPipelineDescriptor new];d.vertexFunction=vs;d.fragmentFunction=fs;
        d.colorAttachments[0].pixelFormat=i<3?MTLPixelFormatRGBA16Float:MTLPixelFormatRGBA8Unorm;
        NSError *error=nil;id<MTLRenderPipelineState> pipeline=[device newRenderPipelineStateWithDescriptor:d error:&error];
        if(!pipeline)return failure(@"post_pipeline",error.localizedDescription);[p addObject:pipeline];
    }
    id<MTLTexture> scene=postTexture(device,32,MTLPixelFormatRGBA16Float);
    id<MTLTexture> a=postTexture(device,8,MTLPixelFormatRGBA16Float),b=postTexture(device,8,MTLPixelFormatRGBA16Float);
    id<MTLTexture> ldr=postTexture(device,32,MTLPixelFormatRGBA8Unorm),out=postTexture(device,32,MTLPixelFormatRGBA8Unorm);
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:2*imageBytes options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!scene||!a||!b||!ldr||!out||!readback||!command)return failure(@"post_resources",@"Bounded HDR and scratch attachments unavailable");
    memset(readback.contents,0xCD,readback.length);
    uint32_t horizontal=0,vertical=1;
    if(!postPass(command,p[0],scene,nil,nil,NULL,0)||
       !postPass(command,p[1],a,scene,nil,f.params,sizeof(f.params))||
       !postPass(command,p[2],b,a,nil,&horizontal,sizeof(horizontal))||
       !postPass(command,p[2],a,b,nil,&vertical,sizeof(vertical)))return failure(@"post_encode",@"HDR source/bright/blur encode failed");
    for(NSUInteger mode=0;mode<2;mode++){
        float glow=mode?f.params[2]:0,sharp=mode?f.params[3]:0;
        if(!postPass(command,p[3],ldr,scene,a,&glow,sizeof(glow))||!postPass(command,p[4],out,ldr,nil,&sharp,sizeof(sharp)))return failure(@"post_resolve",@"HDR resolve or LDR sharpen encode failed");
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"post_readback",@"Post readback encoder unavailable");
        [blit copyFromTexture:out sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:mode*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];[blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"post_gpu",command.error.localizedDescription);
    BOOL passed=YES;NSMutableArray *reports=[NSMutableArray array];NSUInteger changed=0;
    const uint8_t *first=readback.contents,*second=first+imageBytes;
    for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++)changed+=memcmp(first+y*row+x*4,second+y*row+x*4,4)!=0;
    for(NSUInteger mode=0;mode<2;mode++){
        const uint8_t *actual=first+mode*imageBytes;NSUInteger failed=0,worst=0;NSMutableArray *errors=[NSMutableArray array];
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            const uint8_t *px=actual+y*row+x*4,*expected=f.expected[mode]+(y*32+x)*4;
            BOOL bad=px[3]!=255;
            for(NSUInteger c=0;c<3;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>2;}
            if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
        }
        passed&=failed==0;
        [reports addObject:@{@"mode":mode?@"bright_pass_and_sharpen":@"tone_map_only",@"pixels":@1024,@"failed_pixels":@(failed),@"max_rgb_error":@(worst),@"first_mismatches":errors}];
    }
    passed&=changed>0;double gpu=command.GPUEndTime-command.GPUStartTime;
    return @{@"passed":@(passed),@"pixels":@2048,@"channel_tolerance":@2,@"changed_pixels":@(changed),@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"private_attachments":@5,@"quarter_resolution_pingpong":@YES,@"tonemap":@"reinhard_rgb_neutral_fixture",@"modes":reports,@"scope":@"RGBA16Float HDR bright-pass, two-axis blur, Reinhard resolve and RGBA8 sharpening; not full game post parity"};
}


typedef struct {
    int32_t status;uint32_t passes[7],payload;float positions[4][4],normals[4][4];
    PGInfluence influences[4];PGMatrix palettes[2];uint8_t expected[2][2][32*32*4];
} PGUnifiedFixture;
_Static_assert(sizeof(PGUnifiedFixture)==16804 && offsetof(PGUnifiedFixture,expected)==420,"unified frame ABI");
extern PGUnifiedFixture platinum_unified_frame_fixture(void);
extern PGUnifiedFixture platinum_unified_hdr_fixture(void);
static id<MTLRenderPipelineState> unifiedPipeline(id<MTLDevice> device,id<MTLLibrary> library,NSString *vertex,NSString *fragment,MTLPixelFormat format,BOOL depth,BOOL alphaMask,BOOL blend,BOOL additive,NSError **error){
    MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];
    p.vertexFunction=[library newFunctionWithName:vertex];
    if(fragment)p.fragmentFunction=[library newFunctionWithName:fragment];
    if(!p.vertexFunction||(fragment&&!p.fragmentFunction))return nil;
    if(depth)p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
    if(format!=MTLPixelFormatInvalid){
        MTLRenderPipelineColorAttachmentDescriptor *a=p.colorAttachments[0];a.pixelFormat=format;
        if(alphaMask)a.writeMask=MTLColorWriteMaskRed|MTLColorWriteMaskGreen|MTLColorWriteMaskBlue;
        if(blend){a.blendingEnabled=YES;a.sourceRGBBlendFactor=additive?MTLBlendFactorOne:MTLBlendFactorSourceAlpha;a.destinationRGBBlendFactor=MTLBlendFactorOneMinusSourceAlpha;a.sourceAlphaBlendFactor=MTLBlendFactorOne;a.destinationAlphaBlendFactor=MTLBlendFactorOneMinusSourceAlpha;}
    }
    return [device newRenderPipelineStateWithDescriptor:p error:error];
}
static id<MTLTexture> unifiedDepth(id<MTLDevice> device,BOOL sample){
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:32 height:32 mipmapped:NO];
    d.storageMode=MTLStorageModePrivate;d.usage=MTLTextureUsageRenderTarget|(sample?MTLTextureUsageShaderRead:0);
    return [device newTextureWithDescriptor:d];
}
// Single preparation and encoding path used by both the legacy synchronous
// reference runner and the asynchronous ledger-owned runner.
@interface PGUnifiedPrepared:NSObject{
@public
    PGUnifiedFixture f;
    PGLightRasterFixture l;
    PGWaterRasterFixture w;
    BOOL hdr;
    id<MTLRenderPipelineState> shadowPipe,mirrorPipe,lightPipe,skinPipe,waterPipe,particlePipe,postPipe,brightPipe,blurPipe,resolvePipe;
    id<MTLDepthStencilState> writeDepth,readDepth;
    id<MTLTexture> atlas;
    id<MTLSamplerState> sampler;
    id<MTLBuffer> indices,positions,normals,influences,instances,readback;
}
@end
@implementation PGUnifiedPrepared
@end
static PGUnifiedPrepared *prepareUnified(id<MTLDevice> device,id<MTLLibrary> library,BOOL hdr,NSDictionary **problem){
    PGUnifiedFixture f=hdr?platinum_unified_hdr_fixture():platinum_unified_frame_fixture();
    PGLightRasterFixture l=platinum_light_raster_fixture();PGWaterRasterFixture w=platinum_water_raster_fixture();PGRasterFixture particles=platinum_particle_raster_fixture();
    const uint32_t order[7]={1,2,3,4,5,6,7};
    if(f.status||l.status||w.status||particles.status||memcmp(f.passes,order,sizeof(order))||f.payload!=(hdr?32768:20480)){if(problem)*problem=failure(@"unified_cpu",@"Invalid shared frame plan or fixture");return nil;}
    NSError *error=nil;
    MTLPixelFormat format=hdr?MTLPixelFormatRGBA16Float:MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState> shadowPipe=unifiedPipeline(device,library,@"pg4_shadow_caster",nil,MTLPixelFormatInvalid,YES,NO,NO,NO,&error);
    id<MTLRenderPipelineState> mirrorPipe=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_water_source",format,NO,NO,NO,NO,&error);
    id<MTLRenderPipelineState> lightPipe=unifiedPipeline(device,library,@"pg4_light_receiver",@"pg4_light_fragment",format,YES,YES,NO,NO,&error);
    id<MTLRenderPipelineState> skinPipe=unifiedPipeline(device,library,@"pg4_skin_vertex",@"pg4_skin_normal_fragment",format,YES,NO,NO,NO,&error);
    id<MTLRenderPipelineState> waterPipe=unifiedPipeline(device,library,@"pg4_water_plane",@"pg4_water_composite",format,YES,NO,NO,NO,&error);
    id<MTLRenderPipelineState> particlePipe=unifiedPipeline(device,library,@"pg4_particle_vertex",@"pg4_particle_fragment",format,YES,NO,YES,hdr,&error);
    id<MTLRenderPipelineState> postPipe=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_ldr_sharpen",MTLPixelFormatRGBA8Unorm,NO,NO,NO,NO,&error);
    if(!shadowPipe||!mirrorPipe||!lightPipe||!skinPipe||!waterPipe||!particlePipe||!postPipe){if(problem)*problem=failure(@"unified_pipeline",error.localizedDescription?:@"Missing pipeline");return nil;}
    id<MTLRenderPipelineState> brightPipe=nil,blurPipe=nil,resolvePipe=nil;
    if(hdr){
        brightPipe=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_hdr_bright",format,NO,NO,NO,NO,&error);
        blurPipe=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_hdr_blur",format,NO,NO,NO,NO,&error);
        resolvePipe=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_hdr_resolve",MTLPixelFormatRGBA8Unorm,NO,NO,NO,NO,&error);
        if(!brightPipe||!blurPipe||!resolvePipe){if(problem)*problem=failure(@"unified_hdr_pipeline",error.localizedDescription?:@"Missing HDR pipeline");return nil;}
    }
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
    id<MTLDepthStencilState> writeDepth=[device newDepthStencilStateWithDescriptor:ds];ds.depthWriteEnabled=NO;
    id<MTLDepthStencilState> readDepth=[device newDepthStencilStateWithDescriptor:ds];
    MTLTextureDescriptor *ad=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:2 height:2 mipmapped:NO];
    ad.storageMode=MTLStorageModeShared;ad.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> atlas=[device newTextureWithDescriptor:ad];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;sd.sAddressMode=MTLSamplerAddressModeClampToEdge;sd.tAddressMode=MTLSamplerAddressModeClampToEdge;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    const uint16_t ix[6]={0,1,2,0,2,3};
    id<MTLBuffer> indices=[device newBufferWithBytes:ix length:sizeof(ix) options:MTLResourceStorageModeShared];
    id<MTLBuffer> positions=[device newBufferWithBytes:f.positions length:sizeof(f.positions) options:MTLResourceStorageModeShared];
    id<MTLBuffer> normals=[device newBufferWithBytes:f.normals length:sizeof(f.normals) options:MTLResourceStorageModeShared];
    id<MTLBuffer> influences=[device newBufferWithBytes:f.influences length:sizeof(f.influences) options:MTLResourceStorageModeShared];
    if(hdr){const float c[2][4]={{48,24,12,0.5},{12,36,18,0.75}};memcpy(particles.particles[0].color,c[0],sizeof(c[0]));memcpy(particles.particles[1].color,c[1],sizeof(c[1]));}
    id<MTLBuffer> instances=[device newBufferWithBytes:particles.particles length:sizeof(particles.particles) options:MTLResourceStorageModeShared];
    const NSUInteger row=256,imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:2*imageBytes options:MTLResourceStorageModeShared];
    if(!writeDepth||!readDepth||!atlas||!sampler||!indices||!positions||!normals||!influences||!instances||!readback){if(problem)*problem=failure(@"unified_resources",@"Geometry or readback allocation failed");return nil;}
    [atlas replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:particles.atlas bytesPerRow:8];

    PGUnifiedPrepared *p=[PGUnifiedPrepared new];
    p->f=f;
    p->l=l;
    p->w=w;
    p->hdr=hdr;
    p->shadowPipe=shadowPipe;
    p->mirrorPipe=mirrorPipe;
    p->lightPipe=lightPipe;
    p->skinPipe=skinPipe;
    p->waterPipe=waterPipe;
    p->particlePipe=particlePipe;
    p->postPipe=postPipe;
    p->brightPipe=brightPipe;
    p->blurPipe=blurPipe;
    p->resolvePipe=resolvePipe;
    p->writeDepth=writeDepth;
    p->readDepth=readDepth;
    p->atlas=atlas;
    p->sampler=sampler;
    p->indices=indices;
    p->positions=positions;
    p->normals=normals;
    p->influences=influences;
    p->instances=instances;
    p->readback=readback;
    return p;
}
static NSDictionary *encodeUnified(PGUnifiedPrepared *p,NSArray<id<MTLTexture>> *attachments,uint32_t frame,id<MTLCommandBuffer> command){
    PGUnifiedFixture f=p->f;
    PGLightRasterFixture l=p->l;
    PGWaterRasterFixture w=p->w;
    BOOL hdr=p->hdr;
    id<MTLRenderPipelineState> shadowPipe=p->shadowPipe,mirrorPipe=p->mirrorPipe,lightPipe=p->lightPipe,skinPipe=p->skinPipe,waterPipe=p->waterPipe,particlePipe=p->particlePipe,postPipe=p->postPipe,brightPipe=p->brightPipe,blurPipe=p->blurPipe,resolvePipe=p->resolvePipe;
    id<MTLDepthStencilState> writeDepth=p->writeDepth,readDepth=p->readDepth;
    id<MTLTexture> atlas=p->atlas;
    id<MTLSamplerState> sampler=p->sampler;
    id<MTLBuffer> indices=p->indices,positions=p->positions,normals=p->normals,influences=p->influences,instances=p->instances,readback=p->readback;
    if(!command||frame>=2||attachments.count!=(hdr?9:6))return failure(@"unified_encode",@"Invalid frame or attachment layout");
    id<MTLTexture> scene=attachments[0],mirror=attachments[1],snapshot=attachments[2],output=attachments[3],depth=attachments[4],shadow=attachments[5];
    id<MTLTexture> ldr=hdr?attachments[6]:nil,glowA=hdr?attachments[7]:nil,glowB=hdr?attachments[8]:nil;
    const NSUInteger row=256,imageBytes=32*row;
    memset(readback.contents,0xCD,readback.length);
    const PGView view={{{1,0,0,0},{0,1,0,0},{0,0,1,0},{0,0,0,1}},{0,0,0,0},{0,0,32,32}};
    const float basis[2][4]={{1,0,0,0},{0,1,0,0}};const float sharp=0.5;
    const uint32_t paletteCount=1,mirrorMode=1,alphaMode=hdr?1:0;
    const float postParams[4]={7,0.25,0.8,0.5},zeroGlow=0;
    const uint32_t horizontal=0,vertical=1;

        // 1. Refresh the shadow depth map.
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.depthAttachment.texture=shadow;pass.depthAttachment.clearDepth=0;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];if(!enc)return failure(@"unified_shadow",@"Encoder unavailable");
        [enc setRenderPipelineState:shadowPipe];[enc setDepthStencilState:writeDepth];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBytes:l.caster[frame] length:sizeof(l.caster[frame]) atIndex:0];[enc setVertexBytes:&l.params[8][2] length:sizeof(float) atIndex:1];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6];[enc endEncoding];
        // 2. Mirror image (synthetic, not a real mirror camera).
        if(!postPass(command,mirrorPipe,mirror,nil,nil,&mirrorMode,sizeof(mirrorMode)))return failure(@"unified_mirror",@"Encoder unavailable");
        // 3. Shared opaque scene: lit surface and indexed skinned geometry.
        pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=scene;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,1);pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.clearDepth=0;pass.depthAttachment.storeAction=MTLStoreActionStore;
        enc=[command renderCommandEncoderWithDescriptor:pass];if(!enc)return failure(@"unified_scene",@"Encoder unavailable");
        [enc setRenderPipelineState:lightPipe];[enc setDepthStencilState:writeDepth];[enc setCullMode:MTLCullModeNone];
        [enc setVertexBytes:l.params length:sizeof(l.params) atIndex:0];[enc setFragmentBytes:l.params length:sizeof(l.params) atIndex:0];[enc setFragmentTexture:shadow atIndex:0];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [enc setRenderPipelineState:skinPipe];
        [enc setVertexBuffer:positions offset:0 atIndex:0];[enc setVertexBuffer:normals offset:0 atIndex:1];[enc setVertexBuffer:influences offset:0 atIndex:2];
        [enc setVertexBytes:&f.palettes[frame] length:sizeof(PGMatrix) atIndex:3];[enc setVertexBytes:&view length:sizeof(view) atIndex:4];[enc setVertexBytes:&paletteCount length:sizeof(paletteCount) atIndex:5];
        [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:6 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];[enc endEncoding];
        // 4. Snapshot opaque color without CPU access.
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];if(!blit)return failure(@"unified_snapshot",@"Encoder unavailable");
        [blit copyFromTexture:scene sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toTexture:snapshot destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];[blit endEncoding];
        // 5. Load shared color AND depth, water before transparent particles.
        pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=scene;pass.colorAttachments[0].loadAction=MTLLoadActionLoad;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionLoad;pass.depthAttachment.storeAction=MTLStoreActionDontCare;
        enc=[command renderCommandEncoderWithDescriptor:pass];if(!enc)return failure(@"unified_transparent",@"Encoder unavailable");
        [enc setDepthStencilState:readDepth];[enc setCullMode:MTLCullModeNone];
        [enc setRenderPipelineState:waterPipe];[enc setFragmentBytes:w.params length:sizeof(w.params) atIndex:0];[enc setFragmentBytes:&frame length:sizeof(frame) atIndex:1];
        [enc setFragmentTexture:snapshot atIndex:0];[enc setFragmentTexture:mirror atIndex:1];[enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [enc setRenderPipelineState:particlePipe];[enc setVertexBuffer:instances offset:0 atIndex:0];[enc setVertexBytes:basis length:sizeof(basis) atIndex:1];[enc setVertexBytes:&view length:sizeof(view) atIndex:2];
        [enc setFragmentTexture:atlas atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];[enc setFragmentBytes:&alphaMode length:sizeof(alphaMode) atIndex:0];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6 instanceCount:3];[enc endEncoding];
        // 6. Resolve post. No sampling of the active color attachment.
        if(hdr){
            if(!postPass(command,brightPipe,glowA,scene,nil,postParams,sizeof(postParams))||
               !postPass(command,blurPipe,glowB,glowA,nil,&horizontal,sizeof(horizontal))||
               !postPass(command,blurPipe,glowA,glowB,nil,&vertical,sizeof(vertical))||
               !postPass(command,resolvePipe,ldr,scene,glowA,&postParams[2],sizeof(float))||
               !postPass(command,postPipe,output,ldr,nil,&sharp,sizeof(sharp))||
               // Reuse the no-longer-needed LDR intermediate for the diagnostic
               // tone-mapped opaque snapshot, never for scene rendering.
               !postPass(command,resolvePipe,ldr,snapshot,glowA,&zeroGlow,sizeof(zeroGlow)))
                return failure(@"unified_hdr_post",@"HDR bright/blur/resolve/sharpen encode failed");
        }else if(!postPass(command,postPipe,output,scene,nil,&sharp,sizeof(sharp)))return failure(@"unified_post",@"Encoder unavailable");
        // 7. Offscreen presentation substitute: terminal readback of opaque and final.
        blit=[command blitCommandEncoder];if(!blit)return failure(@"unified_terminal",@"Encoder unavailable");
        for(NSUInteger stage=0;stage<2;stage++){
            id<MTLTexture> image=stage==0?(hdr?ldr:snapshot):output;
            [blit copyFromTexture:image sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:stage*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];
        }
        [blit endEncoding];
    return nil;
}
static NSDictionary *compareUnified(PGUnifiedPrepared *p,uint32_t frame,double gpu){
    const PGUnifiedFixture *f=&p->f;BOOL hdr=p->hdr;id<MTLBuffer> readback=p->readback;
    const NSUInteger row=256,imageBytes=32*row;BOOL passed=YES;
        NSMutableArray *stages=[NSMutableArray array];
        for(NSUInteger stage=0;stage<2;stage++){
            const uint8_t *actual=(const uint8_t *)readback.contents+stage*imageBytes;
            NSUInteger failed=0,worst=0;NSMutableArray *errors=[NSMutableArray array];
            for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
                const uint8_t *px=actual+y*row+x*4,*expected=f->expected[frame][stage]+(y*32+x)*4;
                BOOL bad=px[3]!=255;
                for(NSUInteger c=0;c<3;c++){NSUInteger delta=(NSUInteger)abs((int)px[c]-(int)expected[c]);worst=MAX(worst,delta);bad|=delta>3;}
                if(bad){failed++;if(errors.count<8)[errors addObject:@{@"x":@(x),@"y":@(y),@"actual":@[@(px[0]),@(px[1]),@(px[2]),@(px[3])],@"expected":@[@(expected[0]),@(expected[1]),@(expected[2]),@(expected[3])]}];}
            }
            passed&=failed==0;
            [stages addObject:@{@"stage":stage?@"final_post":(hdr?@"opaque_snapshot_tonemapped":@"opaque_snapshot"),@"pixels":@1024,@"failed_pixels":@(failed),@"max_rgb_error":@(worst),@"first_mismatches":errors}];
        }

    return @{@"passed":@(passed),@"frame":@(frame),@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"stages":stages};
}
static NSDictionary *unifiedFrame(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library,BOOL hdr){
    NSDictionary *problem=nil;PGUnifiedPrepared *p=prepareUnified(device,library,hdr,&problem);
    if(!p)return problem?:failure(@"unified_prepare",@"Preparation failed");
    MTLPixelFormat format=hdr?MTLPixelFormatRGBA16Float:MTLPixelFormatRGBA8Unorm;
    // Fixed 32x32 bundle, allocated once, reused only after real completion.
    // This cap is local to the probe, not a production memory ledger.
    const NSUInteger ceiling=6*1024*1024;
    id<MTLTexture> scene=postTexture(device,32,format),mirror=postTexture(device,32,format);
    id<MTLTexture> snapshot=postTexture(device,32,format),output=postTexture(device,32,MTLPixelFormatRGBA8Unorm);
    id<MTLTexture> ldr=hdr?postTexture(device,32,MTLPixelFormatRGBA8Unorm):nil;
    id<MTLTexture> glowA=hdr?postTexture(device,8,format):nil,glowB=hdr?postTexture(device,8,format):nil;
    id<MTLTexture> depth=unifiedDepth(device,NO),shadow=unifiedDepth(device,YES);
    if(!scene||!mirror||!snapshot||!output||!depth||!shadow||(hdr&&(!ldr||!glowA||!glowB)))return failure(@"unified_attachments",@"Shared frame allocation failed");
    NSUInteger actual=0;
    NSArray<id<MTLTexture>> *attachments=hdr?@[scene,mirror,snapshot,output,depth,shadow,ldr,glowA,glowB]:@[scene,mirror,snapshot,output,depth,shadow];
    for(id<MTLTexture> t in attachments){
        if(t.allocatedSize>ceiling-actual)return failure(@"unified_budget",@"Attachment ceiling exceeded");actual+=t.allocatedSize;
    }
    if(actual<p->f.payload+4096+(hdr?5120:0))return failure(@"unified_budget",@"Reported attachment bytes below logical payload");

    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;double gpuTotal=0;
    for(uint32_t frame=0;frame<2;frame++){
        id<MTLCommandBuffer> command=[queue commandBuffer];
        NSDictionary *error=encodeUnified(p,attachments,frame,command);if(error)return error;
        [command commit];[command waitUntilCompleted];
        if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"unified_gpu",command.error.localizedDescription);
        double gpu=command.GPUEndTime-command.GPUStartTime;if(isfinite(gpu)&&gpu>0)gpuTotal+=gpu;
        NSDictionary *report=compareUnified(p,frame,gpu);
        passed&=[report[@"passed"] boolValue];[reports addObject:report];
    }
    return @{@"passed":@(passed),@"pixels":@4096,@"channel_tolerance":@3,@"gpu_seconds":@(gpuTotal),@"logical_frame_payload_bytes":@(p->f.payload),@"allocated_frame_attachment_bytes":@(actual),@"attachment_count":@(attachments.count),@"attachment_reuses":@1,@"opaque_copies":@2,@"commands":@2,@"stored_opaque_depth":@YES,@"frames":reports,@"pass_order":@[@"shadow",@"mirror",@"opaque",@"snapshot",@"water_then_particles",@"post",@"terminal_readback"],@"color_mode":hdr?@"RGBA16Float_HDR":@"RGBA8Unorm_LDR",@"scope":hdr?@"unified synthetic HDR frame with additive particle radiance and pre-tone-map glow, offscreen comparison, not gameplay integration":@"unified synthetic LDR frame, offscreen terminal comparison, not gameplay integration or HDR"};
}

typedef struct{int32_t status;uint32_t reserved;uint64_t serial;void *resource;size_t charged,actual;} PGOwnerLease;
_Static_assert(sizeof(PGOwnerLease)==40,"frame owner ABI");
typedef void *(*PGOwnerAlloc)(void *,uint32_t,size_t,size_t *);
typedef void (*PGOwnerRelease)(void *);
extern int32_t platinum_graphics_owner_init(void);
extern PGOwnerLease platinum_graphics_owner_acquire(uint32_t,size_t,void *,PGOwnerAlloc,PGOwnerRelease);
extern int32_t platinum_graphics_owner_finish(uint64_t,uint32_t);
extern int32_t platinum_graphics_owner_pressure(uint32_t);
extern size_t platinum_graphics_owner_charged(void);
extern int32_t platinum_graphics_owner_release(void);

@interface PGOwnedBundle:NSObject
@property(nonatomic,strong) NSArray<id<MTLTexture>> *textures;
@property(nonatomic,assign) NSUInteger bytes;
@end
@implementation PGOwnedBundle
@end
@interface PGOwnershipProbe:NSObject <MTKViewDelegate>
@property(nonatomic,strong) id<MTLDevice> device;
@property(nonatomic,strong) id<MTLCommandQueue> queue;
@property(nonatomic,strong) NSArray<id<MTLRenderPipelineState>> *pipelines;
@property(nonatomic,strong) NSArray<PGUnifiedPrepared *> *unified;
@property(nonatomic,strong) MTKView *view;
@property(nonatomic,strong) CAMetalLayer *layer;
@property(nonatomic,assign) BOOL waitingDraw;
@property(nonatomic,assign) NSUInteger drawCallbacks,presentationCallbacks,zeroPresentationCallbacks;
@property(nonatomic,assign) NSUInteger drawableID;
@property(nonatomic,strong) id<MTLRenderPipelineState> presentPipeline;
@property(nonatomic,strong) NSMutableArray *presentations;
@property(nonatomic,assign) BOOL waitingPresentation,gpuRetired;
@property(nonatomic,assign) double presentedTime,submitTime;
@property(nonatomic,strong) NSMutableArray *reports;
@property(nonatomic,copy) BOOL (^allowed)(void);
@property(nonatomic,copy) void (^completion)(NSDictionary *);
@property(nonatomic,assign) NSUInteger allocations,peakCharge,peakActual,frame;
@property(nonatomic,assign) BOOL owns,done;
- (void)next;
- (void)submit:(id<CAMetalDrawable>)drawable;
- (void)advancePresented;
- (void)end:(NSString *)error;
@end

static void releaseBundle(void *ptr){if(ptr){id released=CFBridgingRelease(ptr);(void)released;}}
static void *allocateBundle(void *ctx,uint32_t mode,size_t cap,size_t *actual){
    PGOwnershipProbe *owner=(__bridge PGOwnershipProbe *)ctx;
    if(!owner||!actual||mode>1||!cap)return NULL;
    MTLPixelFormat color=mode?MTLPixelFormatRGBA16Float:MTLPixelFormatRGBA8Unorm;
    NSMutableArray<MTLTextureDescriptor *> *descs=[NSMutableArray array];
    // Same fixed attachment configuration as unified renderer. No scene
    // allocation at all until ledger admission invokes this callback.
    const MTLPixelFormat formats[]={color,color,color,MTLPixelFormatRGBA8Unorm,MTLPixelFormatDepth32Float,MTLPixelFormatDepth32Float,MTLPixelFormatRGBA8Unorm,color,color};
    const NSUInteger count=mode?9:6;
    NSUInteger estimate=0;
    for(NSUInteger i=0;i<count;i++){
        NSUInteger side=i>=7?8:32;
        MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:formats[i] width:side height:side mipmapped:NO];
        d.storageMode=MTLStorageModePrivate;d.usage=MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead;
        MTLSizeAndAlign sa=[owner.device heapTextureSizeAndAlignWithDescriptor:d];
        if(!sa.size||sa.size>cap-estimate)return NULL;estimate+=sa.size;
        [descs addObject:d];
    }
    NSMutableArray<id<MTLTexture>> *textures=[NSMutableArray array];NSUInteger bytes=0;
    for(MTLTextureDescriptor *d in descs){
        id<MTLTexture> t=[owner.device newTextureWithDescriptor:d];
        if(!t||!t.allocatedSize||t.allocatedSize>cap-bytes)return NULL;
        bytes+=t.allocatedSize;[textures addObject:t];
    }
    PGOwnedBundle *bundle=[PGOwnedBundle new];bundle.textures=textures;bundle.bytes=bytes;
    ++owner.allocations;*actual=bytes;
    return (__bridge_retained void *)bundle;
}
@implementation PGOwnershipProbe
- (void)end:(NSString *)error{
    if(self.done)return;self.done=YES;
    self.view.paused=YES;self.view.delegate=nil;self.waitingDraw=NO;
    int32_t released=self.owns?platinum_graphics_owner_release():-1;
    self.owns=NO;
    BOOL passed=!error&&released==0&&self.frame==5&&self.allocations==3&&(!self.layer||self.presentations.count==4);
    NSDictionary *r=@{@"passed":@(passed),@"error":error?:@"",@"release_status":@(released),@"commands":@(self.reports.count),@"finished_sequence_frames":@(self.frame),@"draw_callbacks":@(self.drawCallbacks),@"presentation_callbacks":@(self.presentationCallbacks),@"zero_presentation_callbacks":@(self.zeroPresentationCallbacks),@"presentation_scheduler":self.view?@"MTKView":@"none",@"allocations":@(self.allocations),@"pipeline_entries":@(self.unified?(17+(self.presentPipeline?1:0)):self.pipelines.count),@"unified_encoder":@(self.unified!=nil),@"presentation_enabled":@(self.layer!=nil),@"presented_drawables":@(self.presentations.count),@"presentations":self.presentations?:@[],@"drawable_pixel_format":self.layer?@"BGRA8Unorm_sRGB":@"none",@"drawable_width":@(self.layer?self.layer.drawableSize.width:0),@"drawable_height":@(self.layer?self.layer.drawableSize.height:0),@"peak_reserved_bytes":@(self.peakCharge),@"peak_allocated_attachment_bytes":@(self.peakActual),@"frames":self.reports?:@[],@"scope":self.layer?@"actual unified LDR/HDR encoder and native Metal drawable presentation; synthetic 32x32 scene, not gameplay or full-resolution performance":self.unified?@"actual unified LDR/HDR encoder under asynchronous ledger ownership; synthetic offscreen, not gameplay or presentation":@"asynchronous main-owner Metal resource lease exercise, not unified gameplay renderer or presentation"};
    void (^callback)(NSDictionary *)=self.completion;self.completion=nil;self.allowed=nil;
    if(callback)callback(r);
}
- (void)next{
    if(self.done)return;
    if(!self.allowed()||NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self end:@"Lifecycle or thermal admission revoked"];return;}
    if(self.frame==5){[self end:nil];return;}
    // Use the display-driven MTKView path of the earlier Metal probe.
    // A single callback acquires the drawable and submits; no GPU wait.
    if(self.view&&self.frame!=1){
        self.waitingDraw=YES;NSUInteger expected=self.frame;
        self.view.paused=NO;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,3*NSEC_PER_SEC),dispatch_get_main_queue(),^{
            if(!self.done&&self.frame==expected&&self.waitingDraw)
                [self end:@"No MTKView draw callback"];
        });
    }else [self submit:nil];
}
- (void)mtkView:(MTKView *)view drawableSizeWillChange:(CGSize)size{(void)view;(void)size;}
- (void)drawInMTKView:(MTKView *)view{
    if(self.done||view!=self.view||!self.waitingDraw)return;
    self.waitingDraw=NO;view.paused=YES;++self.drawCallbacks;
    if(!self.allowed()||NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){
        [self end:@"Drawable acquisition admission revoked"];return;
    }
    id<CAMetalDrawable> drawable=view.currentDrawable;
    if(!drawable){[self end:@"MTKView drawable unavailable"];return;}
    [self submit:drawable];
}
- (void)advancePresented{
    if(self.done||!self.waitingPresentation||!self.gpuRetired||self.presentedTime<=0)return;
    if(!self.allowed()||NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self end:@"Presentation admission revoked"];return;}
    double elapsed=self.presentedTime-self.submitTime;
    if(!isfinite(elapsed)||elapsed<0){[self end:@"Invalid presented timestamp"];return;}
    [self.presentations addObject:@{@"frame":@(self.frame),@"mode":(self.frame==2||self.frame==3)?@"HDR":@"LDR",@"drawable_id":@(self.drawableID),@"presented_time":@(self.presentedTime),@"submit_to_present_seconds":@(elapsed)}];
    self.waitingPresentation=NO;self.gpuRetired=NO;self.presentedTime=0;
    ++self.frame;[self next];
}
- (void)submit:(id<CAMetalDrawable>)drawable{
    if(self.done)return;
    if(!self.allowed()||NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious){[self end:@"Submission admission revoked"];return;}
    const NSUInteger cap=6*1024*1024;
    // LDR allocate/reuse, revoke the reused flight, HDR allocate/reuse,
    // then replace the idle HDR bundle with LDR. All commands really execute.
    const NSUInteger frame=self.frame;
    const uint32_t mode=(frame==2||frame==3)?1:0;
    if(frame==0){
        PGOwnerLease denied=platinum_graphics_owner_acquire(mode,1,(__bridge void *)self,allocateBundle,releaseBundle);
        if(denied.status==0){platinum_graphics_owner_finish(denied.serial,0);[self end:@"Undersized reservation admitted"];return;}
        if(self.allocations||platinum_graphics_owner_charged()!=0){[self end:@"Denied admission allocated or charged"];return;}
    }
    PGOwnerLease lease=platinum_graphics_owner_acquire(mode,cap,(__bridge void *)self,allocateBundle,releaseBundle);
    if(lease.status||!lease.resource){[self end:@"Frame lease admission failed"];return;}
    self.peakCharge=MAX(self.peakCharge,lease.charged);self.peakActual=MAX(self.peakActual,lease.actual);
    PGOwnedBundle *bundle=(__bridge PGOwnedBundle *)lease.resource;
    NSUInteger expectedAlloc=frame<2?1:frame<4?2:3;
    if(lease.charged!=cap||lease.actual!=bundle.bytes||self.allocations!=expectedAlloc){
        platinum_graphics_owner_finish(lease.serial,0);[self end:@"Incorrect charge or reuse"];return;
    }
    PGOwnerLease busy=platinum_graphics_owner_acquire(mode,cap,(__bridge void *)self,allocateBundle,releaseBundle);
    if(busy.status==0){platinum_graphics_owner_finish(lease.serial,0);[self end:@"Busy slot admitted"];return;}
    id<MTLCommandBuffer> command=[self.queue commandBuffer];
    const NSUInteger row=256,imageBytes=32*row;
    PGUnifiedPrepared *prepared=self.unified?self.unified[mode]:nil;
    const uint32_t pose=(uint32_t)(frame==1||frame==3);
    id<MTLBuffer> readback=prepared?prepared->readback:[self.device newBufferWithLength:imageBytes options:MTLResourceStorageModeShared];
    if(prepared){
        NSDictionary *problem=encodeUnified(prepared,bundle.textures,pose,command);
        if(problem){platinum_graphics_owner_finish(lease.serial,0);[self end:problem[@"error"]?:@"Unified encode failed"];return;}
    }else{
    const uint32_t kind=0;const float zero=0;
    id<MTLTexture> scene=bundle.textures[0],output=bundle.textures[3];
    if(!command||!readback||!postPass(command,self.pipelines[mode],scene,nil,nil,&kind,sizeof(kind))||
        !postPass(command,self.pipelines[mode?3:2],output,scene,mode?scene:nil,&zero,sizeof(zero))){
        platinum_graphics_owner_finish(lease.serial,0);[self end:@"Frame encode failed"];return;
    }
    id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];
    if(!blit){platinum_graphics_owner_finish(lease.serial,0);[self end:@"Readback encoder unavailable"];return;}
    [blit copyFromTexture:output sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:0 destinationBytesPerRow:row destinationBytesPerImage:imageBytes];
    [blit endEncoding];
    }
    BOOL revoke=frame==1;
    if(drawable){
        id<MTLTexture> target=drawable.texture,source=bundle.textures[3];
        if(revoke||!prepared||!self.presentPipeline||target.pixelFormat!=MTLPixelFormatBGRA8Unorm_sRGB||!target.width||!target.height){
            platinum_graphics_owner_finish(lease.serial,0);[self end:@"Invalid presentation target"];return;
        }
        const float size[2]={(float)target.width,(float)target.height};
        // Last pass samples the actual final unified image, never its CPU
        // comparison buffer. Same command retains the lease through sampling.
        if(!postPass(command,self.presentPipeline,target,source,nil,size,sizeof(size))){
            platinum_graphics_owner_finish(lease.serial,0);[self end:@"Presentation encode failed"];return;
        }
        self.waitingPresentation=YES;self.gpuRetired=NO;self.presentedTime=0;
        self.drawableID=drawable.drawableID;
        __weak PGOwnershipProbe *weakSelf=self;
        [drawable addPresentedHandler:^(id<MTLDrawable> displayed){
            double at=displayed.presentedTime;
            dispatch_async(dispatch_get_main_queue(),^{
                PGOwnershipProbe *owner=weakSelf;
                if(!owner||owner.done||owner.frame!=frame||!owner.waitingPresentation)return;
                ++owner.presentationCallbacks;
                if(isfinite(at)&&at>0)owner.presentedTime=at;
                else ++owner.zeroPresentationCallbacks;
                [owner advancePresented];
            });
        }];
        [command presentDrawable:drawable];
    }else if(self.layer&&!revoke){
        platinum_graphics_owner_finish(lease.serial,0);[self end:@"Required drawable missing"];return;
    }
    [command addCompletedHandler:^(id<MTLCommandBuffer> completed){
        BOOL gpuOK=completed.status==MTLCommandBufferStatusCompleted;
        double gpu=completed.GPUEndTime-completed.GPUStartTime;
        dispatch_async(dispatch_get_main_queue(),^{
            BOOL allowed=self.allowed()&&NSProcessInfo.processInfo.thermalState<NSProcessInfoThermalStateSerious;
            if(!allowed)platinum_graphics_owner_pressure(1);
            NSUInteger bad=0,worst=0;NSDictionary *unifiedResult=nil;
            if(gpuOK&&prepared){
                unifiedResult=compareUnified(prepared,pose,gpu);
                for(NSDictionary *stage in unifiedResult[@"stages"]){
                    bad+=[stage[@"failed_pixels"] unsignedIntegerValue];worst=MAX(worst,[stage[@"max_rgb_error"] unsignedIntegerValue]);
                }
                if(![unifiedResult[@"passed"] boolValue]&&!bad)bad=1;
            }else if(gpuOK){
                for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
                    const uint8_t *px=(const uint8_t *)readback.contents+y*row+x*4;
                    uint8_t rgb[3]={32+5*x,64+3*y,200-4*x};BOOL mismatch=px[3]!=255;
                    for(NSUInteger c=0;c<3;c++){
                        float v=(float)rgb[c]/255.0f;
                        int expected=mode?(int)lroundf(255*v/(1+v)):rgb[c];
                        NSUInteger delta=(NSUInteger)abs((int)px[c]-expected);worst=MAX(worst,delta);mismatch|=delta>2;
                    }
                    bad+=mismatch;
                }
            }
            int32_t accepted=platinum_graphics_owner_finish(lease.serial,gpuOK&&bad==0?1:0);
            NSUInteger charged=platinum_graphics_owner_charged();
            [self.reports addObject:@{@"frame":@(frame),@"mode":mode?@"HDR":@"LDR",@"actual_bytes":@(lease.actual),@"charged_before":@(lease.charged),@"charged_after":@(charged),@"retirement_accepted":@(accepted),@"revoked":@(revoke||!allowed),@"pixels":@(gpuOK?(prepared?2048:1024):0),@"failed_pixels":@(bad),@"max_channel_error":@(worst),@"unified_comparison":unifiedResult?:@{},@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0)}];
            if(!allowed||!gpuOK||bad||accepted!=(revoke?0:1)||charged!=(revoke?0:cap)){
                [self end:@"GPU, comparison or retirement check failed"];return;
            }
            if(revoke&&platinum_graphics_owner_pressure(0)!=0){[self end:@"Pressure recovery failed"];return;}
            // A completed token can never retire a new lease.
            if(platinum_graphics_owner_finish(lease.serial,1)>=0){[self end:@"Duplicate completion accepted"];return;}
            if(self.waitingPresentation){
                // Actual GPU completion is the ownership fence. Presented
                // notification is separate display evidence, not a resource
                // retirement substitute. Only the display receipt can time out.
                self.gpuRetired=YES;
                [self advancePresented];
                if(!self.done&&self.frame==frame&&self.waitingPresentation){
                    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,3*NSEC_PER_SEC),dispatch_get_main_queue(),^{
                        if(!self.done&&self.frame==frame&&self.waitingPresentation&&self.gpuRetired)
                            [self end:self.zeroPresentationCallbacks?@"Drawable callback without confirmed display timestamp":@"No confirmed drawable presentation"];
                    });
                }
            }else{++self.frame;[self next];}
        });
    }];
    self.submitTime=CACurrentMediaTime();
    [command commit];
    if(revoke){
        // This is an explicit synthetic pressure event before owner retirement,
        // not a claim that the device itself reported memory pressure.
        int32_t pressure=platinum_graphics_owner_pressure(1);
        BOOL retained=platinum_graphics_owner_charged()==cap;
        if(pressure!=0||!retained){
            // Still drain the actual GPU command. Force fail on retirement.
            self.allowed=^BOOL{return NO;};
        }
    }
}
@end

static void ownershipRun(BOOL full,MTKView *view,BOOL (^allowed)(void),void (^completion)(NSDictionary *)){
    // Pipeline/library setup stays off the UI thread. The cache has four
    // fixed entries keyed by shader and color format, reused across commands.
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        @autoreleasepool{
            id<MTLDevice> device=MTLCreateSystemDefaultDevice();NSError *error=nil;
            NSURL *url=[NSBundle.mainBundle URLForResource:@"graphics_reference" withExtension:@"metallib"];
            id<MTLLibrary> library=url?[device newLibraryWithURL:url error:&error]:nil;
            if(!library&&!url){
                NSURL *sourceURL=[NSBundle.mainBundle URLForResource:@"graphics_reference" withExtension:@"metal"];
                NSString *source=sourceURL?[NSString stringWithContentsOfURL:sourceURL encoding:NSUTF8StringEncoding error:&error]:nil;
                MTLCompileOptions *options=[MTLCompileOptions new];options.fastMathEnabled=NO;
                if(source)library=[device newLibraryWithSource:source options:options error:&error];
            }
            NSMutableArray *pipelines=[NSMutableArray array];NSArray<PGUnifiedPrepared *> *prepared=nil;
            NSDictionary *problem=nil;id<MTLRenderPipelineState> presentPipeline=nil;
            if(library&&full){
                PGUnifiedPrepared *a=prepareUnified(device,library,NO,&problem);
                PGUnifiedPrepared *b=a?prepareUnified(device,library,YES,&problem):nil;
                if(a&&b)prepared=@[a,b];
                if(view)presentPipeline=unifiedPipeline(device,library,@"pg4_screen_vertex",@"pg4_present_fragment",MTLPixelFormatBGRA8Unorm_sRGB,NO,NO,NO,NO,&error);
            }else if(library){
                NSArray *names=@[@"pg4_water_source",@"pg4_water_source",@"pg4_ldr_sharpen",@"pg4_hdr_resolve"];
                for(NSUInteger i=0;i<4;i++){
                    MTLPixelFormat format=i==1?MTLPixelFormatRGBA16Float:MTLPixelFormatRGBA8Unorm;
                    id<MTLRenderPipelineState> p=unifiedPipeline(device,library,@"pg4_screen_vertex",names[i],format,NO,NO,NO,NO,&error);
                    if(!p)break;[pipelines addObject:p];
                }
            }
            NSString *message=problem[@"error"]?:error.localizedDescription?:@"Ownership pipeline preparation failed";
            dispatch_async(dispatch_get_main_queue(),^{
                if((full?prepared.count!=2:pipelines.count!=4)||(view&&!presentPipeline)||!allowed()){completion(failure(@"ownership_prepare",message));return;}
                PGOwnershipProbe *owner=[PGOwnershipProbe new];owner.device=device;owner.queue=[device newCommandQueue];owner.pipelines=pipelines;owner.unified=prepared;
                owner.reports=[NSMutableArray array];owner.allowed=allowed;owner.completion=completion;
                owner.presentations=[NSMutableArray array];owner.view=view;owner.presentPipeline=presentPipeline;
                if(view){
                    view.paused=YES;view.enableSetNeedsDisplay=NO;view.autoResizeDrawable=NO;
                    view.device=device;view.colorPixelFormat=MTLPixelFormatBGRA8Unorm_sRGB;
                    view.depthStencilPixelFormat=MTLPixelFormatInvalid;view.sampleCount=1;
                    view.framebufferOnly=YES;view.preferredFramesPerSecond=60;
                    view.drawableSize=CGSizeMake(192,192);view.delegate=owner;
                    CAMetalLayer *layer=(CAMetalLayer *)view.layer;owner.layer=layer;
                    layer.maximumDrawableCount=2;layer.allowsNextDrawableTimeout=YES;
                }
                if(!owner.queue||platinum_graphics_owner_init()!=0){completion(failure(@"ownership_init",@"Resource owner unavailable"));return;}
                owner.owns=YES;[owner next];
            });
        }
    });
}

void PlatinumGraphicsOwnershipRun(MTKView *view,BOOL (^allowed)(void),void (^completion)(NSDictionary *)){
    if(!view){completion(failure(@"presentation_setup",@"No visible MTKView"));return;}
    ownershipRun(NO,nil,allowed,^(NSDictionary *simple){
        if(![simple[@"passed"] boolValue]||!allowed()){completion(simple);return;}
        ownershipRun(YES,view,allowed,^(NSDictionary *full){
            NSMutableDictionary *result=[simple mutableCopy];
            result[@"unified_owned"]=full;result[@"passed"]=@([simple[@"passed"] boolValue]&&[full[@"passed"] boolValue]);
            completion(result);
        });
    });
}

// Bounded isolated argument-buffer + GPU-generated indexed ICB proof.
// Every expected pixel is checked against the independent texture pattern,
// as well as direct-binding and argument-buffer direct-draw references.
static NSDictionary *texturedICBRaster(id<MTLDevice> device,id<MTLCommandQueue> queue,id<MTLLibrary> library) {
    if(![device supportsFamily:MTLGPUFamilyApple7])
        return @{@"passed":@NO,@"skipped":@YES,@"reason":@"Apple7 required by production bridge"};
    id<MTLFunction> vs=[library newFunctionWithName:@"pgti_vertex"];
    id<MTLFunction> cs=[library newFunctionWithName:@"pgti_translate"];
    if(!vs||!cs)return failure(@"textured_icb_functions",@"Missing shader");
    NSError *error=nil;
    id<MTLComputePipelineState> compute=[device newComputePipelineStateWithFunction:cs error:&error];
    if(!compute)return failure(@"textured_icb_compute",error.localizedDescription);
    id<MTLArgumentEncoder> commandEncoder=[cs newArgumentEncoderWithBufferIndex:0];
    MTLIndirectCommandBufferDescriptor *icbd=[MTLIndirectCommandBufferDescriptor new];
    icbd.commandTypes=MTLIndirectCommandTypeDrawIndexed;
    icbd.inheritPipelineState=YES;icbd.inheritBuffers=YES;
    icbd.maxVertexBufferBindCount=0;icbd.maxFragmentBufferBindCount=0;
    id<MTLIndirectCommandBuffer> icb=[device newIndirectCommandBufferWithDescriptor:icbd maxCommandCount:2 options:MTLResourceStorageModePrivate|MTLResourceHazardTrackingModeTracked];
    if(!icb||!commandEncoder||commandEncoder.encodedLength==0)return failure(@"textured_icb_allocation",@"ICB or command argument encoder unavailable");
    id<MTLBuffer> commandArgs=[device newBufferWithLength:commandEncoder.encodedLength options:MTLResourceStorageModeShared];
    const uint16_t indexData[3]={0,1,2};
    typedef struct {uint32_t indexCount,instanceCount,firstIndex;int32_t baseVertex;uint32_t firstInstance;} PGICBIndexedArgs;
    _Static_assert(sizeof(PGICBIndexedArgs)==20,"Indexed indirect ABI");
    const PGICBIndexedArgs drawData[2]={{3,1,0,0,0},{3,0,0,0,0}};
    id<MTLBuffer> indices=[device newBufferWithBytes:indexData length:sizeof(indexData) options:MTLResourceStorageModeShared];
    id<MTLBuffer> draws=[device newBufferWithBytes:drawData length:sizeof(drawData) options:MTLResourceStorageModeShared];
    const NSUInteger row=256, imageBytes=32*row;
    id<MTLBuffer> readback=[device newBufferWithLength:6*imageBytes options:MTLResourceStorageModeShared];
    if(!commandArgs||!indices||!draws||!readback)return failure(@"textured_icb_buffers",@"Bounded allocation failed");
    [commandEncoder setArgumentBuffer:commandArgs offset:0];
    [commandEncoder setIndirectCommandBuffer:icb atIndex:0];
    // Two opaque and two masked texels; exact normalized nearest sampling.
    const uint8_t pixels[16]={255,32,64,255, 16,240,96,0, 40,80,255,255, 220,180,12,0};
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:2 height:2 mipmapped:NO];
    td.storageMode=MTLStorageModeShared;td.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> image=[device newTextureWithDescriptor:td];
    MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];
    sd.minFilter=MTLSamplerMinMagFilterNearest;sd.magFilter=MTLSamplerMinMagFilterNearest;
    sd.sAddressMode=MTLSamplerAddressModeClampToEdge;sd.tAddressMode=MTLSamplerAddressModeClampToEdge;
    sd.supportArgumentBuffers=YES;
    id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
    td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:32 height:32 mipmapped:NO];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[device newTextureWithDescriptor:td];
    if(!image||!sampler||!target)return failure(@"textured_icb_texture",@"Texture or argument-buffer sampler unavailable");
    [image replaceRegion:MTLRegionMake2D(0,0,2,2) mipmapLevel:0 withBytes:pixels bytesPerRow:8];
    memset(readback.contents,0xCD,readback.length);
    NSArray<NSString *> *directNames=@[@"pgti_direct",@"pgti_direct_mask"];
    NSArray<NSString *> *argumentNames=@[@"pgti_argument",@"pgti_argument_mask"];
    NSMutableArray<id<MTLRenderPipelineState>> *pipelines=[NSMutableArray array];
    NSMutableArray<id<MTLBuffer>> *materials=[NSMutableArray array];
    for(NSUInteger mode=0;mode<2;mode++){
        for(NSUInteger path=0;path<3;path++){
            NSString *name=path==0?directNames[mode]:argumentNames[mode];
            id<MTLFunction> fs=[library newFunctionWithName:name];
            if(!fs)return failure(@"textured_icb_fragment",name);
            MTLRenderPipelineDescriptor *pd=[MTLRenderPipelineDescriptor new];
            pd.vertexFunction=vs;pd.fragmentFunction=fs;
            pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
            pd.supportIndirectCommandBuffers=path==2;
            error=nil;
            id<MTLRenderPipelineState> pipe=[device newRenderPipelineStateWithDescriptor:pd error:&error];
            if(!pipe||(path==2&&!pipe.supportIndirectCommandBuffers))
                return failure(@"textured_icb_pipeline",[NSString stringWithFormat:@"%@ path %lu: %@",name,(unsigned long)path,error.localizedDescription?:@"ICB support not reported"]);
            [pipelines addObject:pipe];
            if(path==1){
                id<MTLArgumentEncoder> ae=[fs newArgumentEncoderWithBufferIndex:0];
                if(!ae||!ae.encodedLength)return failure(@"textured_icb_material_encoder",name);
                id<MTLBuffer> buf=[device newBufferWithLength:ae.encodedLength options:MTLResourceStorageModeShared];
                if(!buf)return failure(@"textured_icb_material_buffer",name);
                [ae setArgumentBuffer:buf offset:0];[ae setTexture:image atIndex:0];[ae setSamplerState:sampler atIndex:1];
                [materials addObject:buf];
            }
        }
    }
    id<MTLCommandBuffer> command=[queue commandBuffer];
    if(!command)return failure(@"textured_icb_command",@"Command buffer unavailable");
    id<MTLComputeCommandEncoder> gen=[command computeCommandEncoder];
    if(!gen)return failure(@"textured_icb_generator",@"Compute encoder unavailable");
    [gen setComputePipelineState:compute];
    [gen setBuffer:commandArgs offset:0 atIndex:0];[gen setBuffer:draws offset:0 atIndex:1];[gen setBuffer:indices offset:0 atIndex:2];
    [gen useResource:icb usage:MTLResourceUsageWrite];
    [gen dispatchThreads:MTLSizeMake(2,1,1) threadsPerThreadgroup:MTLSizeMake(2,1,1)];
    [gen endEncoding];
    for(NSUInteger mode=0;mode<2;mode++)for(NSUInteger path=0;path<3;path++){
        NSUInteger slot=mode*3+path;
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;
        pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        id<MTLRenderCommandEncoder> enc=[command renderCommandEncoderWithDescriptor:pass];
        if(!enc)return failure(@"textured_icb_render",@"Render encoder unavailable");
        [enc setRenderPipelineState:pipelines[slot]];[enc setCullMode:MTLCullModeNone];
        if(path==0){[enc setFragmentTexture:image atIndex:0];[enc setFragmentSamplerState:sampler atIndex:0];}
        else{
            [enc setFragmentBuffer:materials[mode] offset:0 atIndex:0];
            [enc useResource:image usage:MTLResourceUsageRead stages:MTLRenderStageFragment];
        }
        if(path==2){
            // GPU-generated commands reference the index buffer indirectly.
            [enc useResource:indices usage:MTLResourceUsageRead stages:MTLRenderStageVertex];
            [enc executeCommandsInBuffer:icb withRange:NSMakeRange(0,2)];
        }else{
            [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:indices indexBufferOffset:0];
        }
        [enc endEncoding];
        id<MTLBlitCommandEncoder> blit=[command blitCommandEncoder];
        if(!blit)return failure(@"textured_icb_readback",@"Blit encoder unavailable");
        [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(32,32,1) toBuffer:readback destinationOffset:slot*imageBytes destinationBytesPerRow:row destinationBytesPerImage:imageBytes];
        [blit endEncoding];
    }
    [command commit];[command waitUntilCompleted];
    if(command.status!=MTLCommandBufferStatusCompleted)return failure(@"textured_icb_gpu",command.error.localizedDescription);
    const uint8_t *bytes=readback.contents;const uint8_t clear[4]={0,0,0,0};
    NSMutableArray *reports=[NSMutableArray array];BOOL passed=YES;
    for(NSUInteger mode=0;mode<2;mode++)for(NSUInteger path=0;path<3;path++){
        NSUInteger slot=mode*3+path, failures=0, referenceFailures=0, coverage=0;
        for(NSUInteger y=0;y<32;y++)for(NSUInteger x=0;x<32;x++){
            NSUInteger offset=y*row+x*4;
            const uint8_t *p=bytes+slot*imageBytes+offset;
            const uint8_t *reference=bytes+mode*3*imageBytes+offset;
            const uint8_t *texel=pixels+4*((y/16)*2+x/16);
            const uint8_t *expected=mode&&texel[3]<128?clear:texel;
            BOOL bad=NO,referenceBad=NO;
            for(NSUInteger c=0;c<4;c++){bad|=abs((int)p[c]-(int)expected[c])>1;referenceBad|=abs((int)p[c]-(int)reference[c])>1;}
            failures+=bad;referenceFailures+=referenceBad;coverage+=(p[0]|p[1]|p[2]|p[3])!=0;
        }
        BOOL good=failures==0&&referenceFailures==0&&coverage==(mode?512:1024);
        passed&=good;
        [reports addObject:@{@"mode":mode?@"alpha_mask":@"opaque",@"path":@[@"direct_binding",@"argument_direct",@"argument_gpu_icb"][path],@"passed":@(good),@"pixels":@1024,@"expected_mismatches":@(failures),@"direct_mismatches":@(referenceFailures),@"coverage":@(coverage)}];
    }
    return @{@"passed":@(passed),@"modes":reports,@"gpu_generated_indexed_commands":@2,@"zero_instance_commands":@1,@"scope":@"synthetic inherited-buffer indexed ICB raster parity; not gameplay or energy proof"};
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
        NSDictionary *raster=particleRaster(device,queue,library);
        NSDictionary *skinImage=skinRaster(device,queue,library);
        NSDictionary *rigidImage=rigidRaster(device,queue,library);
        NSDictionary *materialImage=materialRaster(device,queue,library);
        NSDictionary *litImage=litRaster(device,queue,library);
        NSDictionary *surface=surfaceDetail(device,queue,library);
        NSDictionary *detailImage=detailRaster(device,queue,library);
        NSDictionary *lightImage=lightRaster(device,queue,library);
        NSDictionary *waterImage=waterRaster(device,queue,library);
        NSDictionary *postImage=postRaster(device,queue,library);
        NSDictionary *unified=unifiedFrame(device,queue,library,NO);
        NSDictionary *unifiedHDR=unifiedFrame(device,queue,library,YES);
        NSDictionary *texturedICB=texturedICBRaster(device,queue,library);
        // Keep existing graphics parity result independent. The ICB proof
        // has its own explicit pass/fail/skip gate and is not gameplay admission.
        BOOL passed=[particles[@"passed"] boolValue]&&[skin[@"passed"] boolValue]&&[math[@"passed"] boolValue]&&[raster[@"passed"] boolValue]&&[skinImage[@"passed"] boolValue]&&[rigidImage[@"passed"] boolValue]&&[materialImage[@"passed"] boolValue]&&[litImage[@"passed"] boolValue]&&[surface[@"passed"] boolValue]&&[detailImage[@"passed"] boolValue]&&[lightImage[@"passed"] boolValue]&&[waterImage[@"passed"] boolValue]&&[postImage[@"passed"] boolValue]&&[unified[@"passed"] boolValue]&&[unifiedHDR[@"passed"] boolValue];
        return @{@"passed":@(passed),@"shader_library":mode,@"device":device.name?:@"unknown",@"gpu_seconds":@(isfinite(gpu)&&gpu>0?gpu:0),@"particle":particles,@"skinning":skin,@"lighting_environment_view":math,@"particle_raster":raster,@"skin_raster":skinImage,@"rigid_raster":rigidImage,@"material_raster":materialImage,@"lit_raster":litImage,@"surface_detail":surface,@"detail_raster":detailImage,@"light_raster":lightImage,@"water_raster":waterImage,@"post_raster":postImage,@"unified_frame":unified,@"unified_hdr_frame":unifiedHDR,@"textured_icb":texturedICB,@"scope":@"isolated compute and raster fixtures, not gameplay graphics parity"};
    }
}
