#import "world_probe.h"
#import <stdint.h>
#import <stddef.h>
#import <string.h>
typedef struct {int32_t status;uint32_t mesh_bytes,texture_bytes,index_offset;uint8_t mesh[198],texture[84];} WorldFixture;
_Static_assert(offsetof(WorldFixture,mesh)==16 && offsetof(WorldFixture,texture)==214 && sizeof(WorldFixture)==300,"Rust/C fixture ABI");
extern WorldFixture platinum_world_fixture(void);
// Fixed diagnostic bounds. 256-byte rows and offsets for all texture copies.
// Geometry upload includes two zero pad bytes for 4-byte blit size alignment.
enum { Side=16, Row=256, GeometryBytes=200, TexOffset=256, Mip0=256, Mip1=1280, Mip2=1792,
       SourceBytes=2048, PixelOffset=2048, ReadBytes=6144, WorldBudget=2*1024*1024 };
static const NSUInteger Offsets[]={Mip0,Mip1,Mip2},Dims[]={4,2,1},TightOffsets[]={0,64,80};
@implementation PlatinumWorldProbe {
    id<MTLDevice> _device; id<MTLCommandQueue> _queue; id<MTLLibrary> _library;
    id<MTLRenderPipelineState> _pipeline;
    BOOL _active;
    NSUInteger _runs,_submitted,_completed,_verified,_errors,_rejected,_peak,_current,_geometryChecks,_mipChecks,_pixelChecks,_pipelineBuilds;
    NSString *_error;
}
- (instancetype)initWithDevice:(id<MTLDevice>)device queue:(id<MTLCommandQueue>)queue library:(id<MTLLibrary>)library {
    if((self=[super init])){_device=device;_queue=queue;_library=library;}return self;
}
- (BOOL)active{return _active;}
- (BOOL)fail:(NSString *)message{++_errors;_error=message;return NO;}
- (BOOL)run:(void (^)(void))finished {
    if(_active||!NSThread.isMainThread){++_rejected;return NO;}
    ++_runs;_error=nil;
    WorldFixture f=platinum_world_fixture();
    if(f.status||f.mesh_bytes!=198||f.texture_bytes!=84||f.index_offset!=192)return [self fail:@"Rust fixture ABI or preparation failed"];
    if(!_pipeline){
        MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];
        p.vertexFunction=[_library newFunctionWithName:@"platinum_world_vertex"];
        p.fragmentFunction=[_library newFunctionWithName:@"platinum_world_fragment"];
        p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
        NSError *error=nil;
        if(p.vertexFunction&&p.fragmentFunction)_pipeline=[_device newRenderPipelineStateWithDescriptor:p error:&error];
        if(!_pipeline)return [self fail:error.localizedDescription?:@"World pipeline creation failed"];
        ++_pipelineBuilds;
    }
    // A fixed diagnostic batch: allocations are bounded by constant descriptors.
    // Check driver-reported allocated size before submission; not a total GPU cap.
    id<MTLBuffer> staging=[_device newBufferWithLength:SourceBytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> geometry=[_device newBufferWithLength:GeometryBytes options:MTLResourceStorageModePrivate];
    id<MTLBuffer> readback=[_device newBufferWithLength:ReadBytes options:MTLResourceStorageModeShared];
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:4 height:4 mipmapped:YES];
    td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageShaderRead;
    id<MTLTexture> texture=[_device newTextureWithDescriptor:td];
    MTLTextureDescriptor *rt=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:Side height:Side mipmapped:NO];
    rt.storageMode=MTLStorageModePrivate;rt.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture> target=[_device newTextureWithDescriptor:rt];
    if(!staging||!geometry||!readback||!texture||!target||texture.mipmapLevelCount!=3)return [self fail:@"World resource allocation failed"];
    NSUInteger bytes=staging.allocatedSize+geometry.allocatedSize+readback.allocatedSize+texture.allocatedSize+target.allocatedSize;
    if(bytes>WorldBudget)return [self fail:@"World diagnostic budget exceeded"];
    uint8_t *src=staging.contents;memset(src,0,SourceBytes);memcpy(src,f.mesh,f.mesh_bytes);
    for(NSUInteger i=0;i<3;i++)for(NSUInteger y=0;y<Dims[i];y++)
        memcpy(src+Offsets[i]+y*Row,f.texture+TightOffsets[i]+y*Dims[i]*4,Dims[i]*4);
    memset(readback.contents,0,ReadBytes);
    id<MTLCommandBuffer> cmd=[_queue commandBuffer];if(!cmd)return [self fail:@"World command creation failed"];
    cmd.label=@"Platinum prepared asset upload + indexed draw + verify";
    id<MTLBlitCommandEncoder> upload=[cmd blitCommandEncoder];if(!upload)return [self fail:@"World upload encoder failed"];
    [upload copyFromBuffer:staging sourceOffset:0 toBuffer:geometry destinationOffset:0 size:GeometryBytes];
    for(NSUInteger i=0;i<3;i++)
        [upload copyFromBuffer:staging sourceOffset:Offsets[i] sourceBytesPerRow:Row sourceBytesPerImage:Row*Dims[i] sourceSize:MTLSizeMake(Dims[i],Dims[i],1) toTexture:texture destinationSlice:0 destinationLevel:i destinationOrigin:MTLOriginMake(0,0,0)];
    [upload endEncoding];
    MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;
    pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,1,1);
    id<MTLRenderCommandEncoder> render=[cmd renderCommandEncoderWithDescriptor:pass];if(!render)return [self fail:@"World render encoder failed"];
    [render setRenderPipelineState:_pipeline];[render setCullMode:MTLCullModeNone];
    [render setVertexBuffer:geometry offset:0 atIndex:0];[render setFragmentTexture:texture atIndex:0];
    float cutoff=0;
    [render setScissorRect:(MTLScissorRect){0,0,Side/2,Side}];[render setFragmentBytes:&cutoff length:sizeof(cutoff) atIndex:0];
    [render drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:geometry indexBufferOffset:f.index_offset];
    cutoff=0.5f;
    [render setScissorRect:(MTLScissorRect){Side/2,0,Side/2,Side}];[render setFragmentBytes:&cutoff length:sizeof(cutoff) atIndex:0];
    [render drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:3 indexType:MTLIndexTypeUInt16 indexBuffer:geometry indexBufferOffset:f.index_offset];
    [render endEncoding];
    id<MTLBlitCommandEncoder> verify=[cmd blitCommandEncoder];if(!verify)return [self fail:@"World verification encoder failed"];
    [verify copyFromBuffer:geometry sourceOffset:0 toBuffer:readback destinationOffset:0 size:GeometryBytes];
    for(NSUInteger i=0;i<3;i++)
        [verify copyFromTexture:texture sourceSlice:0 sourceLevel:i sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(Dims[i],Dims[i],1) toBuffer:readback destinationOffset:Offsets[i] destinationBytesPerRow:Row destinationBytesPerImage:Row*Dims[i]];
    [verify copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(Side,Side,1) toBuffer:readback destinationOffset:PixelOffset destinationBytesPerRow:Row destinationBytesPerImage:Row*Side];
    [verify endEncoding];
    _active=YES;_current=bytes;_peak=MAX(_peak,bytes);++_submitted;
    [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
        BOOL ok=done.status==MTLCommandBufferStatusCompleted;
        NSString *message=ok?nil:done.error.localizedDescription;
        dispatch_async(dispatch_get_main_queue(),^{
            ++self->_completed;
            // Staging/readback captured strongly until completion verification;
            // default command buffer retains private attachments until GPU retirement.
            const uint8_t *a=staging.contents,*b=readback.contents;
            if(ok){
                BOOL meshOK=memcmp(a,b,GeometryBytes)==0;if(meshOK)++self->_geometryChecks;
                BOOL mipOK=YES;
                for(NSUInteger i=0;i<3;i++){
                    BOOL equal=YES;
                    for(NSUInteger y=0;y<Dims[i];y++)if(memcmp(a+Offsets[i]+y*Row,b+Offsets[i]+y*Row,Dims[i]*4))equal=NO;
                    if(equal)++self->_mipChecks;else mipOK=NO;
                }
                static const uint8_t left[]={64,128,192,64},right[]={0,0,255,255};
                BOOL pixels=YES;
                for(NSUInteger y=1;y<Side-1;y++)for(NSUInteger x=1;x<Side-1;x++){
                    if(memcmp(b+PixelOffset+y*Row+x*4,x<Side/2?left:right,4))pixels=NO;
                }
                if(pixels)++self->_pixelChecks;
                if(meshOK&&mipOK&&pixels)++self->_verified;
                else [self fail:@"World geometry, mip or opaque/cutout pixel mismatch"];
            }else [self fail:message?:@"World GPU command failed"];
            self->_active=NO;self->_current=0;
            if(finished)finished();
        });
    }];
    [cmd commit];return YES;
}
- (NSDictionary *)report {
    return @{@"runs":@(_runs),@"submitted":@(_submitted),@"completed":@(_completed),@"verified":@(_verified),
      @"geometry_checks":@(_geometryChecks),@"mip_checks":@(_mipChecks),@"pixel_checks":@(_pixelChecks),
      @"pipeline_builds":@(_pipelineBuilds),@"errors":@(_errors),@"rejected":@(_rejected),@"active":@(_active),
      @"peak_allocated_bytes":@(_peak),@"active_allocated_bytes":@(_current),@"budget_bytes":@(WorldBudget),
      @"last_error":_error?:@"",@"scope":@"Rust-prepared synthetic triangle and 3 mip RGBA8 linear texture; private Metal upload, indexed opaque/cutout offscreen draw, diagnostic readback. Not Fallout world."};
}
@end
