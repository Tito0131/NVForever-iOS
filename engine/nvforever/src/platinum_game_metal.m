#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#import <stdatomic.h>
#import <stdint.h>
#import <string.h>
#import <dispatch/dispatch.h>
#import <math.h>
static uint64_t GPUTimeUS(id<MTLCommandBuffer> cmd){
    double start=cmd.GPUStartTime,end=cmd.GPUEndTime;
    return isfinite(start)&&isfinite(end)&&start>0&&end>start&&end-start<60.0?(uint64_t)((end-start)*1000000.0+0.5):0;
}
// Actual user-owned game mesh/texture upload diagnostic. No renderer takeover.
enum { MaxMips=15, MaxBatch=4*1024*1024 };
typedef struct {uint32_t width,height;size_t offset,row,bytes;} PGMip;
enum { StagingMin=64*1024, StagingMax=1024*1024, PooledPrivateMax=2*1024*1024 };
@interface PGStaging : NSObject {
@public
    atomic_int busy;
    id<MTLBuffer> source,readback;
    NSUInteger capacity;
}
@end
@implementation PGStaging
@end
@interface PGUpload : NSObject {
@public
    atomic_int status;
    uint64_t gpuUS;
    id<MTLCommandQueue> queue;
    PGStaging *staging;
    id<MTLBuffer> source,destination,readback;
    id<MTLTexture> texture;
    NSUInteger bytes,levels;
    NSUInteger offsets[MaxMips],rows[MaxMips],widths[MaxMips],heights[MaxMips],blockRows[MaxMips],tightRows[MaxMips];
}
@end
@implementation PGUpload
- (void)dealloc {
    // Only a pre-submit failure can reach here with a live staging binding;
    // a submitted command retains this object until completion.
    if(staging){source=nil;readback=nil;atomic_store_explicit(&staging->busy,0,memory_order_release);}
}
@end
static id<MTLDevice> Device(void){
    static id<MTLDevice> device;static dispatch_once_t once;
    dispatch_once(&once,^{device=MTLCreateSystemDefaultDevice();});return device;
}
static id<MTLCommandQueue> Queue(void){
    static id<MTLCommandQueue> queue;static dispatch_once_t once;
    dispatch_once(&once,^{queue=[Device() newCommandQueue];});return queue;
}
void *platinum_game_staging_allocate(size_t capacity,size_t *actual){
    @autoreleasepool{
        if(!actual||capacity<StagingMin||capacity>StagingMax||(capacity&(capacity-1)))return NULL;
        *actual=0;id<MTLDevice> d=Device();if(!d)return NULL;
        PGStaging *s=[PGStaging new];if(!s)return NULL;atomic_init(&s->busy,0);s->capacity=capacity;
        s->source=[d newBufferWithLength:capacity options:MTLResourceStorageModeShared];
        s->readback=[d newBufferWithLength:capacity options:MTLResourceStorageModeShared];
        if(!s->source||!s->readback)return NULL;
        NSUInteger n=s->source.allocatedSize+s->readback.allocatedSize;
        if(!n||n>capacity*2)return NULL;
        *actual=n;return (__bridge_retained void *)s;
    }
}
void platinum_game_staging_release(void *handle){
    @autoreleasepool{if(handle){PGStaging *s=(__bridge_transfer PGStaging *)handle;(void)s;}}
}
static BOOL BindStaging(PGUpload *u,id<MTLDevice> d,void *handle,NSUInteger privateBytes,size_t *actual){
    if(!privateBytes||privateBytes>MaxBatch)return NO;
    if(handle){
        PGStaging *s=(__bridge PGStaging *)handle;
        if(!s||u->bytes>s->capacity||privateBytes>PooledPrivateMax)return NO;
        int idle=0;if(!atomic_compare_exchange_strong_explicit(&s->busy,&idle,1,memory_order_acq_rel,memory_order_acquire))return NO;
        u->staging=s;u->source=s->source;u->readback=s->readback;
        *actual=privateBytes;return YES;
    }
    u->source=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
    u->readback=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
    if(!u->source||!u->readback)return NO;
    NSUInteger n=privateBytes+u->source.allocatedSize+u->readback.allocatedSize;
    if(!n||n>MaxBatch)return NO;
    *actual=n;return YES;
}
void *platinum_game_mesh_allocate(const uint8_t *data,size_t len,void *staging,size_t *actual){
    @autoreleasepool{
        if(!data||!actual||!len||len>1024*1024)return NULL;
        id<MTLDevice> d=Device();id<MTLCommandQueue> q=Queue();if(!d||!q)return NULL;
        PGUpload *u=[PGUpload new];if(!u)return NULL;atomic_init(&u->status,0);u->queue=q;u->bytes=(len+3)&~(size_t)3;
        u->destination=[d newBufferWithLength:u->bytes options:MTLResourceStorageModePrivate];
        if(!u->destination||!BindStaging(u,d,staging,u->destination.allocatedSize,actual))return NULL;
        memset(u->source.contents,0,u->bytes);memcpy(u->source.contents,data,len);
        memset(u->readback.contents,0,u->bytes);
        return (__bridge_retained void *)u;
    }
}
// Stable internal format IDs, not raw platform enum values.
static MTLPixelFormat PixelFormat(int code,NSUInteger *block,NSUInteger *bpb){
    *block=1;*bpb=4;
    switch(code){
        case 0:return MTLPixelFormatRGBA8Unorm;
        case 1:return MTLPixelFormatRGBA8Unorm_sRGB;
        case 2:*bpb=1;return MTLPixelFormatR8Unorm;
        case 3:*bpb=1;return MTLPixelFormatR8Snorm;
        case 4:*bpb=2;return MTLPixelFormatRG8Unorm;
        case 5:*bpb=2;return MTLPixelFormatRG8Snorm;
        default:break;
    }
    if(!Device()||![Device() supportsBCTextureCompression])return MTLPixelFormatInvalid;
    *block=4;*bpb=16;
    switch(code){
        case 6:*bpb=8;return MTLPixelFormatBC1_RGBA;
        case 7:*bpb=8;return MTLPixelFormatBC1_RGBA_sRGB;
        case 8:return MTLPixelFormatBC2_RGBA;
        case 9:return MTLPixelFormatBC2_RGBA_sRGB;
        case 10:return MTLPixelFormatBC3_RGBA;
        case 11:return MTLPixelFormatBC3_RGBA_sRGB;
        case 12:*bpb=8;return MTLPixelFormatBC4_RUnorm;
        case 13:*bpb=8;return MTLPixelFormatBC4_RSnorm;
        case 14:return MTLPixelFormatBC5_RGUnorm;
        case 15:return MTLPixelFormatBC5_RGSnorm;
        case 16:return MTLPixelFormatBC7_RGBAUnorm;
        case 17:return MTLPixelFormatBC7_RGBAUnorm_sRGB;
        default:return MTLPixelFormatInvalid;
    }
}
int platinum_game_texture_supported(int code){
    @autoreleasepool{NSUInteger block,bpb;return Device()!=nil&&PixelFormat(code,&block,&bpb)!=MTLPixelFormatInvalid;}
}
void *platinum_game_texture_allocate(const uint8_t *data,size_t len,const PGMip *mips,size_t count,int format,void *staging,size_t *actual){
    @autoreleasepool{
        if(!data||!mips||!actual||!len||len>1024*1024||!count||count>MaxMips)return NULL;
        NSUInteger block,bpb;MTLPixelFormat pixel=PixelFormat(format,&block,&bpb);if(pixel==MTLPixelFormatInvalid)return NULL;
        NSUInteger bytes=0,expected=0;NSUInteger offsets[MaxMips],rows[MaxMips],blockRows[MaxMips];
        for(NSUInteger i=0;i<count;i++){
            PGMip m=mips[i];
            if(!m.width||!m.height||m.width>16384||m.height>16384||
               m.width!=MAX(1u,mips[0].width>>i)||m.height!=MAX(1u,mips[0].height>>i)||
               m.row!=((m.width+block-1)/block)*bpb||m.bytes!=m.row*((m.height+block-1)/block)||m.offset!=expected||
               expected>len||m.bytes>len-expected)return NULL;
            expected+=m.bytes;offsets[i]=bytes;rows[i]=(m.row+255)&~(size_t)255;
            blockRows[i]=(m.height+block-1)/block;
            if(rows[i]>MaxBatch/blockRows[i]||bytes>MaxBatch-rows[i]*blockRows[i])return NULL;
            bytes+=rows[i]*blockRows[i];
        }
        if(expected!=len||bytes>MaxBatch/2)return NULL;
        id<MTLDevice> dev=Device();id<MTLCommandQueue> q=Queue();if(!dev||!q)return NULL;
        PGUpload *u=[PGUpload new];if(!u)return NULL;atomic_init(&u->status,0);u->queue=q;u->bytes=bytes;u->levels=count;
        MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:pixel width:mips[0].width height:mips[0].height mipmapped:count>1];
        td.mipmapLevelCount=count;td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageShaderRead;
        u->texture=[dev newTextureWithDescriptor:td];
        if(!u->texture||!BindStaging(u,dev,staging,u->texture.allocatedSize,actual))return NULL;
        uint8_t *dst=u->source.contents;memset(dst,0,bytes);memset(u->readback.contents,0,bytes);
        for(NSUInteger i=0;i<count;i++){
            u->offsets[i]=offsets[i];u->rows[i]=rows[i];u->widths[i]=mips[i].width;u->heights[i]=mips[i].height;
            u->blockRows[i]=blockRows[i];u->tightRows[i]=mips[i].row;
            for(NSUInteger y=0;y<blockRows[i];y++)memcpy(dst+offsets[i]+y*rows[i],data+mips[i].offset+y*mips[i].row,mips[i].row);
        }
        return (__bridge_retained void *)u;
    }
}
int platinum_game_upload_start(void *handle){
    @autoreleasepool{
        PGUpload *u=(__bridge PGUpload *)handle;if(!u||atomic_load(&u->status)!=0)return 0;
        id<MTLCommandBuffer> cmd=[u->queue commandBuffer];if(!cmd)return 0;
        id<MTLBlitCommandEncoder> e=[cmd blitCommandEncoder];if(!e)return 0;
        if(u->destination){
            [e copyFromBuffer:u->source sourceOffset:0 toBuffer:u->destination destinationOffset:0 size:u->bytes];
            [e copyFromBuffer:u->destination sourceOffset:0 toBuffer:u->readback destinationOffset:0 size:u->bytes];
        }else{
            for(NSUInteger i=0;i<u->levels;i++){
                MTLSize sz=MTLSizeMake(u->widths[i],u->heights[i],1);MTLOrigin origin=MTLOriginMake(0,0,0);
                NSUInteger imageBytes=u->rows[i]*u->blockRows[i];
                [e copyFromBuffer:u->source sourceOffset:u->offsets[i] sourceBytesPerRow:u->rows[i] sourceBytesPerImage:imageBytes sourceSize:sz toTexture:u->texture destinationSlice:0 destinationLevel:i destinationOrigin:origin];
                [e copyFromTexture:u->texture sourceSlice:0 sourceLevel:i sourceOrigin:origin sourceSize:sz toBuffer:u->readback destinationOffset:u->offsets[i] destinationBytesPerRow:u->rows[i] destinationBytesPerImage:imageBytes];
            }
        }
        [e endEncoding];atomic_store(&u->status,1);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
            BOOL ok=done.status==MTLCommandBufferStatusCompleted;
            if(ok){
                const uint8_t *a=u->source.contents,*b=u->readback.contents;
                if(u->destination)ok=memcmp(a,b,u->bytes)==0;
                else for(NSUInteger i=0;i<u->levels;i++)for(NSUInteger y=0;y<u->blockRows[i];y++)
                    if(memcmp(a+u->offsets[i]+y*u->rows[i],b+u->offsets[i]+y*u->rows[i],u->tightRows[i]))ok=NO;
            }
            u->gpuUS=GPUTimeUS(done);
            PGStaging *stage=u->staging;u->source=nil;u->readback=nil;u->staging=nil;
            // No staging reads/writes after busy is cleared. Completion is
            // published last; owner may now reuse the pair.
            if(stage)atomic_store_explicit(&stage->busy,0,memory_order_release);
            atomic_store_explicit(&u->status,ok?2:-1,memory_order_release);
        }];
        [cmd commit];return 1;
    }
}
int platinum_game_upload_status(void *handle,uint64_t *gpuUS){
    PGUpload *u=(__bridge PGUpload *)handle;if(!u||!gpuUS)return -1;
    int status=atomic_load_explicit(&u->status,memory_order_acquire);
    *gpuUS=(status==2||status==-1)?u->gpuUS:0;return status;
}
void platinum_game_upload_release(void *handle){
    @autoreleasepool{if(handle){PGUpload *u=(__bridge_transfer PGUpload *)handle;(void)u;}}
}

// One bounded offscreen scene sample. No visible surface or gameplay mutation.
enum { DrawSide=128, DrawRow=512, DrawLimit=512*1024, DrawInstances=8, DrawGroups=16 };
typedef struct {void *mesh,*texture;const float *rows;size_t instances,indexOffset,indexCount;int32_t wide;float cutoff;float base[4];uint32_t material,layerCount;void *layers[6];} PGGroup;
_Static_assert(sizeof(PGGroup)==128,"PGGroup ABI");
@interface PGDraw : NSObject {
@public
    atomic_int status;
    atomic_uint covered;
    uint64_t gpuUS;
}
@end
@implementation PGDraw
@end
// One reusable target set per Rust owner. Never shared between scopes.
@interface PGTarget : NSObject {
@public
    atomic_int busy;
    id<MTLTexture> color,depth;
    id<MTLBuffer> readback;
    id<MTLDepthStencilState> depthState;
}
@end
@implementation PGTarget
@end
void *platinum_game_target_allocate(size_t *actual){
    @autoreleasepool{
        if(!actual)return NULL;*actual=0;
        id<MTLDevice> dev=Device();if(!dev)return NULL;
        PGTarget *target=[PGTarget new];if(!target)return NULL;atomic_init(&target->busy,0);
        MTLTextureDescriptor *cd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:DrawSide height:DrawSide mipmapped:NO];
        cd.storageMode=MTLStorageModePrivate;cd.usage=MTLTextureUsageRenderTarget|MTLTextureUsageShaderRead;
        target->color=[dev newTextureWithDescriptor:cd];
        MTLTextureDescriptor *dd=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:DrawSide height:DrawSide mipmapped:NO];
        dd.storageMode=MTLStorageModeMemoryless;dd.usage=MTLTextureUsageRenderTarget;
        target->depth=[dev newTextureWithDescriptor:dd];
        if(!target->depth){dd.storageMode=MTLStorageModePrivate;target->depth=[dev newTextureWithDescriptor:dd];}
        target->readback=[dev newBufferWithLength:DrawRow*DrawSide options:MTLResourceStorageModeShared];
        MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionLessEqual;ds.depthWriteEnabled=YES;
        target->depthState=[dev newDepthStencilStateWithDescriptor:ds];
        if(!target->color||!target->depth||!target->readback||!target->depthState)return NULL;
        NSUInteger bytes=target->color.allocatedSize+target->depth.allocatedSize+target->readback.allocatedSize;
        if(!bytes||bytes>DrawLimit)return NULL;
        *actual=bytes;return (__bridge_retained void *)target;
    }
}
void platinum_game_target_release(void *handle){
    @autoreleasepool{if(handle){PGTarget *target=(__bridge_transfer PGTarget *)handle;(void)target;}}
}
static id<MTLRenderPipelineState> DrawPipeline(NSUInteger kind){
    static id<MTLRenderPipelineState> flat,tex,terrain,billboard;static dispatch_once_t once;
    dispatch_once(&once,^{
        NSString *source=@"#include <metal_stdlib>\nusing namespace metal;\n"
        "struct V{packed_float3 p;packed_float3 n;packed_float4 t;packed_float2 uv;packed_float4 c;};"
        "struct O{float4 p [[position]];float2 uv;float4 c;};struct S{packed_float4 base;float cut;uint material;uint layers;};"
        "vertex O vmain(const device V* v [[buffer(0)]],constant float4* m [[buffer(1)]],uint i [[vertex_id]],uint instance [[instance_id]]){O o;float4 p=float4(float3(v[i].p),1);uint k=instance*4;o.p=float4(dot(m[k],p),dot(m[k+1],p),dot(m[k+2],p),dot(m[k+3],p));o.uv=float2(v[i].uv);o.c=float4(v[i].c);return o;}"
        "fragment float4 flatmain(O o [[stage_in]],constant S& p [[buffer(0)]]){if(p.material==0)return float4(1,0.5,0,1);float4 c=float4(p.base)*o.c;if(c.a<p.cut)discard_fragment();return float4(c.rgb,1);}"
        "fragment float4 texmain(O o [[stage_in]],texture2d<float> t [[texture(0)]],constant S& p [[buffer(0)]]){constexpr sampler s(coord::normalized,address::repeat,filter::linear,mip_filter::linear);float4 c=t.sample(s,o.uv)*float4(p.base)*o.c;if(c.a<p.cut)discard_fragment();return float4(c.rgb,1);}"
        "struct TV{packed_float3 p;packed_float2 uv;packed_float4 a;packed_float2 b;packed_float3 tint;packed_float2 unused;};"
        "struct TO{float4 p [[position]];float2 uv;float4 a;float2 b;float3 tint;};"
        "vertex TO terrainv(const device TV* v [[buffer(0)]],constant float4* m [[buffer(1)]],uint i [[vertex_id]],uint instance [[instance_id]]){TO o;float4 p=float4(float3(v[i].p),1);uint k=instance*4;o.p=float4(dot(m[k],p),dot(m[k+1],p),dot(m[k+2],p),dot(m[k+3],p));o.uv=float2(v[i].uv);o.a=float4(v[i].a);o.b=float2(v[i].b);o.tint=float3(v[i].tint);return o;}"
        "fragment float4 terrainf(TO o [[stage_in]],constant S& p [[buffer(0)]],texture2d<float> base [[texture(0)]],texture2d<float> l0 [[texture(1)]],texture2d<float> l1 [[texture(2)]],texture2d<float> l2 [[texture(3)]],texture2d<float> l3 [[texture(4)]],texture2d<float> l4 [[texture(5)]],texture2d<float> l5 [[texture(6)]]){constexpr sampler s(coord::normalized,address::repeat,filter::linear,mip_filter::linear);float2 dx=dfdx(o.uv),dy=dfdy(o.uv);gradient2d grad(dx,dy);float3 c=0;float remain=1;"
        "if(p.layers>5){float a=saturate(o.b.y);if(a>0)c+=l5.sample(s,o.uv,grad).rgb*a;remain*=1-a;}"
        "if(p.layers>4&&remain>0){float a=saturate(o.b.x);if(a>0)c+=l4.sample(s,o.uv,grad).rgb*(a*remain);remain*=1-a;}"
        "if(p.layers>3&&remain>0){float a=saturate(o.a.w);if(a>0)c+=l3.sample(s,o.uv,grad).rgb*(a*remain);remain*=1-a;}"
        "if(p.layers>2&&remain>0){float a=saturate(o.a.z);if(a>0)c+=l2.sample(s,o.uv,grad).rgb*(a*remain);remain*=1-a;}"
        "if(p.layers>1&&remain>0){float a=saturate(o.a.y);if(a>0)c+=l1.sample(s,o.uv,grad).rgb*(a*remain);remain*=1-a;}"
        "if(p.layers>0&&remain>0){float a=saturate(o.a.x);if(a>0)c+=l0.sample(s,o.uv,grad).rgb*(a*remain);remain*=1-a;}"
        "if(remain>0)c+=base.sample(s,o.uv,grad).rgb*remain;return float4(c*o.tint*float4(p.base).rgb,1);}"
        "struct BV{packed_float3 foot;packed_float2 uv;packed_float2 corner;packed_float3 unused0;packed_float3 unused1;packed_float3 unused2;};"
        "vertex O boardv(const device BV* v [[buffer(0)]],constant float4* m [[buffer(1)]],constant S& p [[buffer(2)]],uint i [[vertex_id]]){O o;float3 foot=float3(v[i].foot);float2 d=float3(p.base.x,p.base.y,p.base.z).xy-foot.xy;float n=dot(d,d);float2 right=n>1e-6?float2(-d.y,d.x)*rsqrt(n):float2(1,0);float2 corner=float2(v[i].corner);float4 q=float4(foot+float3(right*corner.x,corner.y),1);o.p=float4(dot(m[0],q),dot(m[1],q),dot(m[2],q),dot(m[3],q));o.uv=float2(v[i].uv);o.c=float4(1);return o;}"
        "fragment float4 boardf(O o [[stage_in]],texture2d<float> t [[texture(0)]],constant S& p [[buffer(0)]]){constexpr sampler s(coord::normalized,address::repeat,filter::linear,mip_filter::linear);float4 c=t.sample(s,o.uv);if(c.a<p.cut)discard_fragment();return float4(c.rgb,1);}";
        NSError *error=nil;id<MTLLibrary> library=[Device() newLibraryWithSource:source options:nil error:&error];
        if(!library)return;
        for(NSUInteger i=0;i<4;i++){
            MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];p.vertexFunction=[library newFunctionWithName:i==3?@"boardv":(i==2?@"terrainv":@"vmain")];
            p.fragmentFunction=[library newFunctionWithName:i==3?@"boardf":(i==2?@"terrainf":(i?@"texmain":@"flatmain"))];
            p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
            p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
            id<MTLRenderPipelineState> pipeline=[Device() newRenderPipelineStateWithDescriptor:p error:&error];
            if(i==3)billboard=pipeline;else if(i==2)terrain=pipeline;else if(i)tex=pipeline;else flat=pipeline;
        }
    });return kind==3?billboard:(kind==2?terrain:(kind?tex:flat));
}
static void *DrawWorld(void *targetHandle,const PGGroup *groups,size_t count,BOOL readPixels){
    @autoreleasepool{
        PGTarget *target=(__bridge PGTarget *)targetHandle;
        if(!target||atomic_load_explicit(&target->busy,memory_order_acquire)||!groups||!count||count>DrawGroups)return NULL;
        // Validate every group before allocating or encoding any draw.
        for(NSUInteger i=0;i<count;i++){
            PGGroup q=groups[i];
            PGUpload *g=(__bridge PGUpload *)q.mesh,*t=(__bridge PGUpload *)q.texture;
            if(!g||!q.rows||!q.instances||q.instances>DrawInstances||atomic_load_explicit(&g->status,memory_order_acquire)!=2||!g->destination||!q.indexCount||q.indexCount%3||q.indexOffset%64)return NULL;
            NSUInteger stride=q.wide?4:2;
            if(q.indexOffset>=g->destination.length||q.indexCount>(g->destination.length-q.indexOffset)/stride)return NULL;
            if(t&&(!t->texture||atomic_load_explicit(&t->status,memory_order_acquire)!=2))return NULL;
            if(q.material>3||!isfinite(q.cutoff)||q.cutoff<0||q.cutoff>1||(!q.material&&t)||q.layerCount>6||(q.material==2?(!t||!q.layerCount):q.layerCount!=0))return NULL;
            for(NSUInteger j=0;j<q.layerCount;j++){PGUpload *layer=(__bridge PGUpload *)q.layers[j];if(!layer||!layer->texture||atomic_load_explicit(&layer->status,memory_order_acquire)!=2)return NULL;}
            if(q.material==3&&(!t||q.instances!=1))return NULL;
            for(int a=0;a<4;a++)if(!isfinite(q.base[a])||(q.material!=3&&q.base[a]<0))return NULL;
            if(!DrawPipeline(q.material>=2?q.material:(t!=nil)))return NULL;
        }
        // The owner retains this allocation and its charge through completion.
        id<MTLTexture> color=target->color,depth=target->depth;
        id<MTLBuffer> readback=target->readback;
        id<MTLDepthStencilState> state=target->depthState;
        id<MTLCommandBuffer> cmd=[Queue() commandBuffer];if(!cmd)return NULL;
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=color;pass.colorAttachments[0].loadAction=MTLLoadActionClear;
        pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.storeAction=MTLStoreActionDontCare;pass.depthAttachment.clearDepth=1;
        id<MTLRenderCommandEncoder> e=[cmd renderCommandEncoderWithDescriptor:pass];if(!e)return NULL;
        [e setDepthStencilState:state];[e setCullMode:MTLCullModeNone];
        id<MTLRenderPipelineState> last=nil;
        for(NSUInteger i=0;i<count;i++){
            PGGroup q=groups[i];
            PGUpload *g=(__bridge PGUpload *)q.mesh,*t=(__bridge PGUpload *)q.texture;
            id<MTLRenderPipelineState> pipeline=DrawPipeline(q.material>=2?q.material:(t!=nil));
            if(last!=pipeline){[e setRenderPipelineState:pipeline];last=pipeline;}
            [e setVertexBuffer:g->destination offset:0 atIndex:0];[e setVertexBytes:q.rows length:64*q.instances atIndex:1];
            [e setFragmentTexture:t?t->texture:nil atIndex:0];
            if(q.material==2){for(NSUInteger j=0;j<6;j++){PGUpload *layer=j<q.layerCount?(__bridge PGUpload *)q.layers[j]:t;[e setFragmentTexture:layer->texture atIndex:j+1];}}
            struct {float base[4];float cut;uint32_t material,layers;} params={{q.base[0],q.base[1],q.base[2],q.base[3]},q.cutoff,q.material,q.layerCount};
            [e setFragmentBytes:&params length:sizeof(params) atIndex:0];
            if(q.material==3)[e setVertexBytes:&params length:sizeof(params) atIndex:2];
            [e drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:q.indexCount indexType:q.wide?MTLIndexTypeUInt32:MTLIndexTypeUInt16 indexBuffer:g->destination indexBufferOffset:q.indexOffset instanceCount:q.instances];
        }
        [e endEncoding];
        if(readPixels){
            id<MTLBlitCommandEncoder> blit=[cmd blitCommandEncoder];if(!blit)return NULL;
            [blit copyFromTexture:color sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(DrawSide,DrawSide,1) toBuffer:readback destinationOffset:0 destinationBytesPerRow:DrawRow destinationBytesPerImage:DrawRow*DrawSide];
            [blit endEncoding];
        }
        PGDraw *d=[PGDraw new];if(!d)return NULL;atomic_init(&d->status,1);atomic_init(&d->covered,0);
        atomic_store_explicit(&target->busy,1,memory_order_release);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
            BOOL ok=done.status==MTLCommandBufferStatusCompleted;unsigned covered=0;
            if(ok&&readPixels){const uint8_t *b=readback.contents;for(NSUInteger i=0;i<DrawSide*DrawSide;i++)covered+=b[i*4+3]!=0;}
            d->gpuUS=GPUTimeUS(done);atomic_store(&d->covered,covered);
            // No target access after clearing busy; publish terminal status last.
            atomic_store_explicit(&target->busy,0,memory_order_release);
            atomic_store_explicit(&d->status,ok?2:-1,memory_order_release);
        }];
        [cmd commit];return (__bridge_retained void *)d;
    }
}
// Separate reverse-Z live-source diagnostic. Never mix these groups with
// the old forward-Z pass and never reveal a partial scene as gameplay.
typedef struct {float clip_rows[4][4],camera_origin[4],viewport[4];} PG4LiveView;
typedef struct {float world_rows[3][4],normal_rows[3][4],orientation[4];} PG4LiveRigid;
typedef struct {float base[4],emissive[4],parameters[4],uv_rows[2][4],emissive_rule[4];uint32_t flags[4];} PG4LiveMaterial;
typedef struct {void *mesh,*diffuse,*normal;const PG4LiveRigid *rigid;size_t instances,indexOffset,indexCount;
    uint32_t wide,xy;PG4LiveMaterial material;uint32_t diffuseSampler,normalSampler,specularMask,specularAllowed;} PG4LiveGroup;
_Static_assert(sizeof(PG4LiveView)==96&&sizeof(PG4LiveRigid)==112&&sizeof(PG4LiveMaterial)==112&&sizeof(PG4LiveGroup)==192&&offsetof(PG4LiveGroup,material)==64&&offsetof(PG4LiveGroup,diffuseSampler)==176,"Phase4 live ABI");
typedef struct {float ambientExposure[4];uint32_t counts[4];} PG4LightHeader;
typedef struct {float positionRange[4],directionKind[4],color[4],cone[4];uint32_t flags[4];} PG4Light;
typedef struct {PG4LightHeader header;PG4Light lights[36];} PG4LightPacket;
typedef struct {uint32_t flags[4];float dfg[4];} PG4Detail;
_Static_assert(sizeof(PG4LightHeader)==32&&sizeof(PG4Light)==80&&sizeof(PG4LightPacket)==2912&&offsetof(PG4LightPacket,lights)==32&&sizeof(PG4Detail)==32,"Phase4 light ABI");
static id<MTLRenderPipelineState> PG4Color,PG4Normal,PG4Lit,PG4Specular;
static id<MTLTexture> PG4DFG;
static id<MTLSamplerState> PG4DFGSampler;
static id<MTLDepthStencilState> PG4Depth;
static id<MTLSamplerState> PG4Sampler;
static id<MTLTexture> PG4White;
// Fixed owner-thread cache: only requested explicit variants allocate.
static id<MTLSamplerState> PG4SourceSamplers[64];
static id<MTLSamplerState> PG4SourceSampler(uint32_t code){
    if(!code)return PG4Sampler; // dummy white binding only
    if(code>64)return nil;
    NSUInteger index=code-1;
    if(PG4SourceSamplers[index])return PG4SourceSamplers[index];
    MTLSamplerDescriptor *s=[MTLSamplerDescriptor new];
    s.minFilter=MTLSamplerMinMagFilterLinear;s.magFilter=MTLSamplerMinMagFilterLinear;s.mipFilter=MTLSamplerMipFilterLinear;
    s.sAddressMode=(index&1)?MTLSamplerAddressModeRepeat:MTLSamplerAddressModeClampToEdge;
    s.tAddressMode=(index&2)?MTLSamplerAddressModeRepeat:MTLSamplerAddressModeClampToEdge;
    s.rAddressMode=MTLSamplerAddressModeClampToEdge;s.normalizedCoordinates=YES;
    s.lodMinClamp=0;s.lodMaxClamp=32;s.maxAnisotropy=1+index/4;
    id<MTLSamplerState> state=[Device() newSamplerStateWithDescriptor:s];
    if(state)PG4SourceSamplers[index]=state;
    return state;
}
int platinum_game_phase4_prepare(const uint8_t *bytes,size_t len,const uint8_t *dfg,size_t dfgLen){
    @autoreleasepool{
        if(!bytes||!len)return 0;
        static dispatch_once_t once;
        dispatch_once(&once,^{
            id<MTLDevice> device=Device();
            if(!device){NSLog(@"Platinum phase4 init failed stage=device");return;}
            // One owned copy; the public DEFAULT destructor does not free Rust static data.
            dispatch_data_t data=dispatch_data_create(bytes,len,dispatch_get_global_queue(QOS_CLASS_UTILITY,0),DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            if(!data){NSLog(@"Platinum phase4 init failed stage=dispatch_data");return;}
            NSError *error=nil;
            id<MTLLibrary> library=[device newLibraryWithData:data error:&error];
            if(!library){NSLog(@"Platinum phase4 init failed stage=library error=%@",error);return;}
            id<MTLFunction> vertex=[library newFunctionWithName:@"pg4_rigid_vertex"];
            if(!vertex){NSLog(@"Platinum phase4 init failed stage=vertex");return;}
            id<MTLRenderPipelineState> color=nil,normal=nil;
            for(NSUInteger mode=0;mode<2;mode++){
                NSString *name=mode?@"pg4_live_normal_diagnostic":@"pg4_material_prelight";
                MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];
                p.vertexFunction=vertex;p.fragmentFunction=[library newFunctionWithName:name];
                if(!p.fragmentFunction){NSLog(@"Platinum phase4 init failed stage=fragment name=%@",name);return;}
                p.label=name;
                p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
                error=nil;
                id<MTLRenderPipelineState> state=[device newRenderPipelineStateWithDescriptor:p error:&error];
                if(!state){NSLog(@"Platinum phase4 init failed stage=pipeline name=%@ error=%@",name,error);return;}
                if(mode)normal=state;else color=state;
            }
            MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];ds.depthCompareFunction=MTLCompareFunctionGreaterEqual;ds.depthWriteEnabled=YES;
            id<MTLDepthStencilState> depth=[device newDepthStencilStateWithDescriptor:ds];
            if(!depth){NSLog(@"Platinum phase4 init failed stage=depth");return;}
            // Controlled sampler for source diagnostic, not sampler parity.
            MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];sd.minFilter=MTLSamplerMinMagFilterLinear;sd.magFilter=MTLSamplerMinMagFilterLinear;sd.mipFilter=MTLSamplerMipFilterLinear;
            sd.sAddressMode=MTLSamplerAddressModeRepeat;sd.tAddressMode=MTLSamplerAddressModeRepeat;
            id<MTLSamplerState> sampler=[device newSamplerStateWithDescriptor:sd];
            if(!sampler){NSLog(@"Platinum phase4 init failed stage=sampler");return;}
            MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm_sRGB width:1 height:1 mipmapped:NO];
            td.storageMode=MTLStorageModeShared;td.usage=MTLTextureUsageShaderRead;
            id<MTLTexture> whiteTexture=[device newTextureWithDescriptor:td];
            if(!whiteTexture){NSLog(@"Platinum phase4 init failed stage=white_texture");return;}
            uint8_t white[4]={255,255,255,255};
            [whiteTexture replaceRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0 withBytes:white bytesPerRow:4];
            // Optional lighting pipeline. A failure must not disable the existing
            // source albedo/normal diagnostics. No runtime shader compilation.
            id<MTLRenderPipelineState> lit=nil;
            id<MTLFunction> litFragment=[library newFunctionWithName:@"pg4_material_display_detail"];
            if(litFragment){
                MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];p.label=@"pg4_material_display_detail";
                p.vertexFunction=vertex;p.fragmentFunction=litFragment;p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
                error=nil;lit=[device newRenderPipelineStateWithDescriptor:p error:&error];
                if(!lit)NSLog(@"Platinum phase4 optional lighting pipeline failed error=%@",error);
            }else{NSLog(@"Platinum phase4 optional lighting function missing");}
            // Optional, fixed 64x64 RG16Float copy of the actual legacy LUT.
            // Only create this pipeline if the source was captured and checked.
            if(lit&&dfg&&dfgLen==64*64*4){
                MTLTextureDescriptor *lutDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:64 height:64 mipmapped:NO];
                lutDesc.storageMode=MTLStorageModeShared;lutDesc.usage=MTLTextureUsageShaderRead;
                id<MTLTexture> lut=[device newTextureWithDescriptor:lutDesc];
                MTLSamplerDescriptor *ls=[MTLSamplerDescriptor new];
                ls.minFilter=MTLSamplerMinMagFilterLinear;ls.magFilter=MTLSamplerMinMagFilterLinear;ls.mipFilter=MTLSamplerMipFilterNotMipmapped;
                ls.sAddressMode=MTLSamplerAddressModeClampToEdge;ls.tAddressMode=MTLSamplerAddressModeClampToEdge;ls.rAddressMode=MTLSamplerAddressModeClampToEdge;
                id<MTLSamplerState> lutSampler=[device newSamplerStateWithDescriptor:ls];
                id<MTLFunction> spec=[library newFunctionWithName:@"pg4_live_display_specular"];
                if(lut&&lut.allocatedSize<=64*1024&&lutSampler&&spec){
                    [lut replaceRegion:MTLRegionMake2D(0,0,64,64) mipmapLevel:0 withBytes:dfg bytesPerRow:256];
                    MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];p.label=@"pg4_live_display_specular";
                    p.vertexFunction=vertex;p.fragmentFunction=spec;p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
                    error=nil;id<MTLRenderPipelineState> pipeline=[device newRenderPipelineStateWithDescriptor:p error:&error];
                    if(pipeline){PG4DFG=lut;PG4DFGSampler=lutSampler;PG4Specular=pipeline;}
                    else NSLog(@"Platinum phase4 optional specular pipeline failed error=%@",error);
                }
            }
            // Publish the complete required set only after all resources succeeded.
            // ARC releases every local resource on a failed initialization.
            PG4Color=color;PG4Normal=normal;PG4Lit=lit;PG4Depth=depth;PG4Sampler=sampler;PG4White=whiteTexture;
            NSLog(@"Platinum phase4 init ready embedded_bytes=%zu",len);
        });
        return PG4Color&&PG4Normal&&PG4Depth&&PG4Sampler&&PG4White?1:0;
    }
}
int platinum_game_phase4_lighting_ready(void){return PG4Lit?1:0;}
int platinum_game_phase4_specular_ready(void){return PG4Specular&&PG4DFG&&PG4DFGSampler?1:0;}
void *platinum_game_phase4_draw(void *targetHandle,const PG4LiveView *view,const PG4LiveGroup *groups,size_t count,const PG4LightPacket *lighting){
    @autoreleasepool{
        PGTarget *target=(__bridge PGTarget *)targetHandle;
        if(!target||!view||!groups||!count||count>DrawGroups||!PG4Color||!PG4Normal||!PG4Depth||!PG4Sampler||!PG4White||
            atomic_load_explicit(&target->busy,memory_order_acquire))return NULL;
        BOOL directionalOnly=lighting&&lighting->header.counts[0]>0;
        if(lighting){
            if(!PG4Lit||lighting->header.counts[0]>36||lighting->header.counts[1]||lighting->header.counts[2]||lighting->header.counts[3]||!isfinite(lighting->header.ambientExposure[3])||lighting->header.ambientExposure[3]<=0)return NULL;
            for(uint32_t i=0;i<lighting->header.counts[0];i++){
                if(lighting->lights[i].flags[0]||lighting->lights[i].flags[1]||lighting->lights[i].flags[2]||lighting->lights[i].flags[3])return NULL;
                if(lighting->lights[i].directionKind[3]!=0)directionalOnly=NO;
            }
        }
        for(NSUInteger i=0;i<count;i++){
            PG4LiveGroup q=groups[i];PGUpload *g=(__bridge PGUpload *)q.mesh,*d=(__bridge PGUpload *)q.diffuse,*n=(__bridge PGUpload *)q.normal;
            if(!g||!g->destination||atomic_load_explicit(&g->status,memory_order_acquire)!=2||!q.rigid||!q.instances||q.instances>DrawInstances||
                !q.indexCount||q.indexCount%3||q.indexOffset%64||q.wide>1||q.xy>1)return NULL;
            if(q.indexOffset>=g->destination.length||q.indexCount>(g->destination.length-q.indexOffset)/(q.wide?4:2))return NULL;
            if(((q.material.flags[0]&1u)!=0)!=(d!=nil)||q.material.flags[1]!=(n?1u:0u)||(!n&&q.xy))return NULL;
            if(d&&(!d->texture||atomic_load_explicit(&d->status,memory_order_acquire)!=2))return NULL;
            if(n&&(!n->texture||atomic_load_explicit(&n->status,memory_order_acquire)!=2))return NULL;
            if(q.specularMask>1||q.specularAllowed>1||(q.specularMask&&(!n||q.xy)))return NULL;
            if((q.diffuseSampler!=0)!=(d!=nil)||(q.normalSampler!=0)!=(n!=nil)||q.diffuseSampler>64||q.normalSampler>64)return NULL;
            if(!PG4SourceSampler(q.diffuseSampler)||(n&&!PG4SourceSampler(q.normalSampler)))return NULL;
        }
        id<MTLCommandBuffer> cmd=[Queue() commandBuffer];if(!cmd)return NULL;
        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target->color;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,0);
        pass.depthAttachment.texture=target->depth;pass.depthAttachment.loadAction=MTLLoadActionClear;pass.depthAttachment.storeAction=MTLStoreActionDontCare;pass.depthAttachment.clearDepth=0;
        id<MTLRenderCommandEncoder> e=[cmd renderCommandEncoderWithDescriptor:pass];if(!e)return NULL;
        [e setDepthStencilState:PG4Depth];[e setCullMode:MTLCullModeNone];
        [e setVertexBytes:view length:sizeof(*view) atIndex:1];
        if(lighting){
            [e setFragmentBytes:&lighting->header length:sizeof(lighting->header) atIndex:1];
            // Metal setBytes copies immediately; at most 2880 bytes, with one
            // zero record for the empty-light case to satisfy buffer binding.
            [e setFragmentBytes:lighting->lights length:MAX(1u,lighting->header.counts[0])*sizeof(PG4Light) atIndex:2];
        }
        id<MTLRenderPipelineState> last=nil;
        for(NSUInteger i=0;i<count;i++){
            PG4LiveGroup q=groups[i];PGUpload *g=(__bridge PGUpload *)q.mesh,*d=(__bridge PGUpload *)q.diffuse,*n=(__bridge PGUpload *)q.normal;
            BOOL specular=directionalOnly&&q.specularAllowed&&platinum_game_phase4_specular_ready();
            id<MTLRenderPipelineState> pipeline=lighting?(specular?PG4Specular:PG4Lit):(n?PG4Normal:PG4Color);
            if(last!=pipeline){[e setRenderPipelineState:pipeline];last=pipeline;}
            [e setVertexBuffer:g->destination offset:0 atIndex:0];[e setVertexBytes:q.rigid length:q.instances*sizeof(PG4LiveRigid) atIndex:2];
            [e setFragmentBytes:&q.material length:sizeof(q.material) atIndex:0];
            [e setFragmentTexture:d?d->texture:PG4White atIndex:0];
            [e setFragmentSamplerState:PG4SourceSampler(q.diffuseSampler) atIndex:0];
            if(lighting){
                // Existing verified detail shader, diffuse-only. No invented DFG
                // or specular contribution; absent normal binds unused white.
                PG4Detail detail={.flags={n?(q.xy?2u:1u):0u,specular?q.specularMask:0u,0,0},.dfg={0,0,0,0}};
                if(specular){[e setFragmentTexture:PG4DFG atIndex:2];[e setFragmentSamplerState:PG4DFGSampler atIndex:2];}
                [e setFragmentBytes:&detail length:sizeof(detail) atIndex:3];
                [e setFragmentTexture:n?n->texture:PG4White atIndex:1];
                [e setFragmentSamplerState:PG4SourceSampler(q.normalSampler) atIndex:1];
            }else if(n){[e setFragmentTexture:n->texture atIndex:1];[e setFragmentSamplerState:PG4SourceSampler(q.normalSampler) atIndex:1];[e setFragmentBytes:&q.xy length:sizeof(q.xy) atIndex:1];}
            [e drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:q.indexCount indexType:q.wide?MTLIndexTypeUInt32:MTLIndexTypeUInt16 indexBuffer:g->destination indexBufferOffset:q.indexOffset instanceCount:q.instances];
        }
        [e endEncoding];
        id<MTLBuffer> readback=target->readback;
        id<MTLBlitCommandEncoder> blit=[cmd blitCommandEncoder];if(!blit)return NULL;
        [blit copyFromTexture:target->color sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(DrawSide,DrawSide,1) toBuffer:readback destinationOffset:0 destinationBytesPerRow:DrawRow destinationBytesPerImage:DrawRow*DrawSide];[blit endEncoding];
        PGDraw *d=[PGDraw new];if(!d)return NULL;atomic_init(&d->status,1);atomic_init(&d->covered,0);
        atomic_store_explicit(&target->busy,1,memory_order_release);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
            BOOL ok=done.status==MTLCommandBufferStatusCompleted;unsigned covered=0;
            if(ok){const uint8_t *b=readback.contents;for(NSUInteger i=0;i<DrawSide*DrawSide;i++)covered+=b[i*4+3]!=0;}
            d->gpuUS=GPUTimeUS(done);atomic_store(&d->covered,covered);
            atomic_store_explicit(&target->busy,0,memory_order_release);atomic_store_explicit(&d->status,ok?2:-1,memory_order_release);
        }];
        [cmd commit];return (__bridge_retained void *)d;
    }
}
void *platinum_game_draw(void *targetHandle,const PGGroup *groups,size_t count){return DrawWorld(targetHandle,groups,count,YES);}
void *platinum_game_draw_gpu_only(void *targetHandle,const PGGroup *groups,size_t count){return DrawWorld(targetHandle,groups,count,NO);}
int platinum_game_draw_status(void *handle,uint32_t *covered,uint64_t *gpuUS){
    PGDraw *d=(__bridge PGDraw *)handle;if(!d||!covered||!gpuUS)return -1;
    int status=atomic_load_explicit(&d->status,memory_order_acquire);*covered=atomic_load(&d->covered);*gpuUS=(status==2||status==-1)?d->gpuUS:0;return status;
}
void platinum_game_draw_release(void *handle){@autoreleasepool{if(handle){PGDraw *d=(__bridge_transfer PGDraw *)handle;(void)d;}}}

// Optional CPU snapshot of the already completed 128x128 Metal diagnostic.
// No new drawable acquisition, no second GPU pass, no input interception.
static UIView *PGPreview=nil;
static void HideGpuPreview(void);
void platinum_game_preview_hide(void){
    @autoreleasepool{
        if(![NSThread isMainThread])return;
        [PGPreview removeFromSuperview];PGPreview=nil;HideGpuPreview();
    }
}
static UIWindow *PreviewWindow(void){
    if(![NSThread isMainThread]||UIApplication.sharedApplication.applicationState!=UIApplicationStateActive)return nil;
    UIWindow *chosen=nil;
    for(UIScene *scene in UIApplication.sharedApplication.connectedScenes){
        if(scene.activationState!=UISceneActivationStateForegroundActive||![scene isKindOfClass:UIWindowScene.class])continue;
        for(UIWindow *window in ((UIWindowScene *)scene).windows){
            if(!window.isKeyWindow||window.hidden||window.alpha<=0||window.windowLevel!=UIWindowLevelNormal)continue;
            if(chosen&&chosen!=window)return nil;
            chosen=window;
        }
    }
    return chosen;
}
int platinum_game_preview_show(void *targetHandle,void *drawHandle,float aspect){
    @autoreleasepool{
        if(![NSThread isMainThread]||!isfinite(aspect)||aspect<0.25f||aspect>4.0f)return 0;
        PGTarget *target=(__bridge PGTarget *)targetHandle;PGDraw *draw=(__bridge PGDraw *)drawHandle;
        if(!target||!draw||atomic_load_explicit(&target->busy,memory_order_acquire)||atomic_load_explicit(&draw->status,memory_order_acquire)!=2||!atomic_load(&draw->covered))return 0;
        UIWindow *window=PreviewWindow();if(!window)return 0;
        if(target->readback.length<DrawRow*DrawSide||!target->readback.contents)return 0;
        // Independent 64 KiB snapshot: UIKit never borrows the reusable Metal buffer.
        NSData *data=[NSData dataWithBytes:target->readback.contents length:DrawRow*DrawSide];
        if(!data)return 0;
        CGDataProviderRef provider=CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
        CGColorSpaceRef space=CGColorSpaceCreateWithName(kCGColorSpaceLinearSRGB);
        if(!provider||!space){if(provider)CGDataProviderRelease(provider);if(space)CGColorSpaceRelease(space);return 0;}
        CGImageRef cg=CGImageCreate(DrawSide,DrawSide,8,32,DrawRow,space,(CGBitmapInfo)(kCGBitmapByteOrder32Big|kCGImageAlphaPremultipliedLast),provider,NULL,false,kCGRenderingIntentDefault);
        CGDataProviderRelease(provider);CGColorSpaceRelease(space);
        if(!cg)return 0;
        UIImage *image=[UIImage imageWithCGImage:cg];CGImageRelease(cg);if(!image)return 0;
        CGRect safe=UIEdgeInsetsInsetRect(window.bounds,window.safeAreaInsets);
        CGFloat width=MIN(192.0,CGRectGetWidth(safe)*0.27);
        CGFloat height=width/(CGFloat)aspect;
        if(height>CGRectGetHeight(safe)*0.35){height=CGRectGetHeight(safe)*0.35;width=height*(CGFloat)aspect;}
        if(width<48||height<24)return 0;
        UIView *panel=[[UIView alloc] initWithFrame:CGRectMake(CGRectGetMinX(safe)+8,CGRectGetMinY(safe)+8,width,height+22)];
        if(!panel)return 0;
        panel.backgroundColor=UIColor.blackColor;panel.clipsToBounds=YES;panel.userInteractionEnabled=NO;panel.accessibilityElementsHidden=YES;
        UILabel *label=[[UILabel alloc] initWithFrame:CGRectMake(0,0,width,22)];
        label.font=[UIFont systemFontOfSize:10 weight:UIFontWeightSemibold];label.text=@"PLATINUM • SAMPLE";label.textColor=UIColor.whiteColor;label.textAlignment=NSTextAlignmentCenter;label.adjustsFontSizeToFitWidth=YES;label.userInteractionEnabled=NO;
        UIImageView *view=[[UIImageView alloc] initWithImage:image];view.frame=CGRectMake(0,22,width,height);view.contentMode=UIViewContentModeScaleToFill;view.userInteractionEnabled=NO;
        [panel addSubview:label];[panel addSubview:view];
        [PGPreview removeFromSuperview];PGPreview=panel;[window addSubview:panel];
        return 1;
    }
}

// GPU-backed diagnostic presentation. No CPU pixel reads, no new UIWindow.
// Main-thread view ownership, serial worker drawable acquisition, one admitted
// job at a time. The Rust owner retains its target until terminal status.
@interface PGGpuPresent : NSObject {
@public
    atomic_int status;
    atomic_bool cancelled;
    uint64_t gpuUS;
}
@end
@implementation PGGpuPresent
@end
static UIView *PGGpuPanel=nil;
static PGGpuPresent *PGGpuJob=nil;
// Owner thread only. Window identity is checked before exposing a completed panel.
static __weak UIWindow *PGGpuWindow=nil;
static void HideGpuPreview(void){
    if(PGGpuJob)atomic_store_explicit(&PGGpuJob->cancelled,true,memory_order_release);
    [PGGpuPanel removeFromSuperview];PGGpuPanel=nil;PGGpuJob=nil;PGGpuWindow=nil;
}
static id<MTLRenderPipelineState> PreviewPipeline(void){
    static id<MTLRenderPipelineState> pipeline;static dispatch_once_t once;
    dispatch_once(&once,^{
        NSString *source=@"#include <metal_stdlib>\nusing namespace metal;\n"
        "struct O{float4 p [[position]];float2 uv;};"
        "vertex O pv(uint i [[vertex_id]]){float2 u=float2((i<<1)&2,i&2);O o;o.uv=u;o.p=float4(u.x*2-1,1-u.y*2,0,1);return o;}"
        "fragment float4 pf(O o [[stage_in]],texture2d<float> t [[texture(0)]]){constexpr sampler s(coord::normalized,address::clamp_to_edge,filter::linear);return float4(t.sample(s,o.uv).rgb,1);}";
        NSError *error=nil;id<MTLLibrary> lib=[Device() newLibraryWithSource:source options:nil error:&error];if(!lib)return;
        MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];p.vertexFunction=[lib newFunctionWithName:@"pv"];p.fragmentFunction=[lib newFunctionWithName:@"pf"];p.colorAttachments[0].pixelFormat=MTLPixelFormatBGRA8Unorm_sRGB;
        pipeline=[Device() newRenderPipelineStateWithDescriptor:p error:&error];
    });return pipeline;
}
void *platinum_game_gpu_preview_start(void *targetHandle,void *drawHandle,float aspect){
    @autoreleasepool{
        if(![NSThread isMainThread]||!isfinite(aspect)||aspect<0.25f||aspect>4.0f||PGGpuJob)return NULL;
        PGTarget *target=(__bridge PGTarget *)targetHandle;PGDraw *draw=(__bridge PGDraw *)drawHandle;
        if(!target||!draw||atomic_load_explicit(&target->busy,memory_order_acquire)||atomic_load_explicit(&draw->status,memory_order_acquire)!=2)return NULL;
        UIWindow *window=PreviewWindow();if(!window)return NULL;
        CGRect safe=UIEdgeInsetsInsetRect(window.bounds,window.safeAreaInsets);
        CGFloat width=MIN(192.0,CGRectGetWidth(safe)*0.27),height=width/(CGFloat)aspect;
        if(height>CGRectGetHeight(safe)*0.35){height=CGRectGetHeight(safe)*0.35;width=height*(CGFloat)aspect;}
        if(width<48||height<24)return NULL;
        UIView *panel=[[UIView alloc] initWithFrame:CGRectMake(CGRectGetMinX(safe)+8,CGRectGetMinY(safe)+8,width,height+22)];
        PGGpuPresent *job=[PGGpuPresent new];CAMetalLayer *layer=[CAMetalLayer layer];if(!panel||!job||!layer)return NULL;
        atomic_init(&job->status,1);atomic_init(&job->cancelled,false);
        panel.backgroundColor=UIColor.blackColor;panel.clipsToBounds=YES;panel.userInteractionEnabled=NO;panel.accessibilityElementsHidden=YES;
        UILabel *label=[[UILabel alloc] initWithFrame:CGRectMake(0,0,width,22)];label.font=[UIFont systemFontOfSize:10 weight:UIFontWeightSemibold];label.text=@"PLATINUM • GPU SAMPLE";label.textColor=UIColor.whiteColor;label.textAlignment=NSTextAlignmentCenter;label.adjustsFontSizeToFitWidth=YES;label.userInteractionEnabled=NO;
        layer.device=Device();if(!layer.device)return NULL;
        layer.pixelFormat=MTLPixelFormatBGRA8Unorm_sRGB;layer.framebufferOnly=YES;layer.opaque=YES;
        layer.maximumDrawableCount=2;layer.allowsNextDrawableTimeout=YES;layer.presentsWithTransaction=NO;
        layer.frame=CGRectMake(0,22,width,height);layer.drawableSize=CGSizeMake(DrawSide,DrawSide);
        CGColorSpaceRef space=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);if(!space)return NULL;layer.colorspace=space;CGColorSpaceRelease(space);
        // Keep the drawable layer attached and eligible for acquisition, but conceal
        // the initial image until the command completes and the owner approves it.
        panel.alpha=0.01;[panel.layer addSublayer:layer];[panel addSubview:label];[window addSubview:panel];
        PGGpuPanel=panel;PGGpuJob=job;PGGpuWindow=window;
        static dispatch_queue_t worker;static dispatch_once_t once;dispatch_once(&once,^{worker=dispatch_queue_create("platinum.gpu.preview",DISPATCH_QUEUE_SERIAL);});
        id<MTLTexture> source=target->color;
        // Do not hold the game thread on nextDrawable or pipeline compilation.
        dispatch_async(worker,^{@autoreleasepool{
            if(atomic_load_explicit(&job->cancelled,memory_order_acquire)){atomic_store_explicit(&job->status,-2,memory_order_release);return;}
            id<MTLRenderPipelineState> pipeline=PreviewPipeline();
            id<CAMetalDrawable> drawable=pipeline?[layer nextDrawable]:nil;
            if(atomic_load_explicit(&job->cancelled,memory_order_acquire)){atomic_store_explicit(&job->status,-2,memory_order_release);return;}
            if(!drawable||drawable.texture.width!=DrawSide||drawable.texture.height!=DrawSide){atomic_store_explicit(&job->status,-1,memory_order_release);return;}
            id<MTLCommandBuffer> cmd=[Queue() commandBuffer];if(!cmd){atomic_store_explicit(&job->status,-1,memory_order_release);return;}
            MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];pass.colorAttachments[0].texture=drawable.texture;
            pass.colorAttachments[0].loadAction=MTLLoadActionDontCare;pass.colorAttachments[0].storeAction=MTLStoreActionStore;
            id<MTLRenderCommandEncoder> e=[cmd renderCommandEncoderWithDescriptor:pass];if(!e){atomic_store_explicit(&job->status,-1,memory_order_release);return;}
            [e setRenderPipelineState:pipeline];[e setFragmentTexture:source atIndex:0];[e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[e endEncoding];
            if(atomic_load_explicit(&job->cancelled,memory_order_acquire)){atomic_store_explicit(&job->status,-2,memory_order_release);return;}
            [cmd presentDrawable:drawable];
            [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
                job->gpuUS=GPUTimeUS(done);
                int result=atomic_load_explicit(&job->cancelled,memory_order_acquire)?-2:(done.status==MTLCommandBufferStatusCompleted?2:-1);
                atomic_store_explicit(&job->status,result,memory_order_release);
            }];[cmd commit];
        }});
        return (__bridge_retained void *)job;
    }
}
int platinum_game_gpu_preview_status(void *handle,uint64_t *gpuUS){
    PGGpuPresent *job=(__bridge PGGpuPresent *)handle;if(!job||!gpuUS)return -1;
    int status=atomic_load_explicit(&job->status,memory_order_acquire);*gpuUS=(status==2||status==-1||status==-2)?job->gpuUS:0;return status;
}
int platinum_game_gpu_preview_current(void){
    if(![NSThread isMainThread]||!PGGpuJob||!PGGpuPanel||!PGGpuWindow)return 0;
    return PreviewWindow()==PGGpuWindow&&PGGpuPanel.superview==PGGpuWindow;
}
int platinum_game_gpu_preview_reveal(void *handle){
    if(![NSThread isMainThread]||!platinum_game_gpu_preview_current())return 0;
    PGGpuPresent *job=(__bridge PGGpuPresent *)handle;
    if(!job||job!=PGGpuJob||atomic_load_explicit(&job->cancelled,memory_order_acquire)||atomic_load_explicit(&job->status,memory_order_acquire)!=2)return 0;
    PGGpuPanel.alpha=1.0;return 1;
}
void platinum_game_gpu_preview_release(void *handle){@autoreleasepool{if(handle){PGGpuPresent *job=(__bridge_transfer PGGpuPresent *)handle;(void)job;}}}
