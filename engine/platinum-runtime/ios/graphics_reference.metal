// Platinum Phase 4: native shader building blocks and compilation entry
// points. Standalone validation only. No existing game pipeline calls them.
// All host structures use scalar-packed row-major data. Coordinate systems,
// visibility, texture identity, draw order and lifetime remain adapter-owned.
#include <metal_stdlib>
using namespace metal;

struct PG4View {
    packed_float4 clip_rows[4];
    packed_float4 camera_origin;
    packed_float4 viewport;
};
struct PG4Particle {
    packed_float4 center_half;
    packed_float2 sin_cos;
    packed_float4 rect;
    packed_float4 color;
};
struct PG4Matrix { packed_float4 row[4]; };
struct PG4Influence { packed_uint4 joints; packed_float4 weights; };
static_assert(sizeof(PG4View)==96,"view ABI");
static_assert(sizeof(PG4Particle)==56,"particle ABI");
static_assert(sizeof(PG4Matrix)==64,"matrix ABI");
static_assert(sizeof(PG4Influence)==32,"influence ABI");

inline float4 pg4_apply(PG4Matrix m,float4 p) {
    return float4(dot(float4(m.row[0]),p),dot(float4(m.row[1]),p),
                  dot(float4(m.row[2]),p),dot(float4(m.row[3]),p));
}
inline float4 pg4_clip(constant PG4View& view,float3 p) {
    float4 v=float4(p-float3(view.camera_origin.x,view.camera_origin.y,view.camera_origin.z),1.0);
    return float4(dot(float4(view.clip_rows[0]),v),dot(float4(view.clip_rows[1]),v),
                  dot(float4(view.clip_rows[2]),v),dot(float4(view.clip_rows[3]),v));
}
// Static payload only: never interpret geometry-only, folded or card lanes here.
struct PG4RigidInstance{packed_float4 world_rows[3];packed_float4 normal_rows[3];packed_float4 orientation;};
struct PG4RigidVertex{packed_float3 position;packed_float3 normal;packed_float4 tangent;packed_float2 uv;packed_float4 color;};
static_assert(sizeof(PG4RigidInstance)==112,"rigid instance ABI");
static_assert(sizeof(PG4RigidVertex)==64,"static vertex ABI");
struct PG4RigidVarying{float4 position [[position]];float3 relative_world;float3 normal;float4 tangent;float2 uv;float4 color;};
inline float3 pg4_safe_unit(float3 x){
    float s=max(abs(x.x),max(abs(x.y),abs(x.z)));
    return s>0.0&&isfinite(s)?normalize(x/s):float3(0.0);
}
vertex PG4RigidVarying pg4_rigid_vertex(const device PG4RigidVertex* vertices [[buffer(0)]],
    constant PG4View& view [[buffer(1)]],constant PG4RigidInstance* instances [[buffer(2)]],
    uint vid [[vertex_id]],uint iid [[instance_id]]){
    PG4RigidVertex v=vertices[vid];PG4RigidInstance m=instances[iid];
    float4 p=float4(float3(v.position),1.0),n=float4(float3(v.normal),0.0),t=float4(float3(v.tangent.x,v.tangent.y,v.tangent.z),0.0);
    PG4RigidVarying o;
    o.relative_world=float3(dot(float4(m.world_rows[0]),p),dot(float4(m.world_rows[1]),p),dot(float4(m.world_rows[2]),p));
    float4 rel=float4(o.relative_world,1.0);
    o.position=float4(dot(float4(view.clip_rows[0]),rel),dot(float4(view.clip_rows[1]),rel),dot(float4(view.clip_rows[2]),rel),dot(float4(view.clip_rows[3]),rel));
    o.normal=pg4_safe_unit(float3(dot(float4(m.normal_rows[0]),n),dot(float4(m.normal_rows[1]),n),dot(float4(m.normal_rows[2]),n)));
    float3 tangent=float3(dot(float4(m.world_rows[0]),t),dot(float4(m.world_rows[1]),t),dot(float4(m.world_rows[2]),t));
    // Match source MikkTSpace vertex normalization, not a Gram-Schmidt rewrite.
    o.tangent=float4(pg4_safe_unit(tangent),v.tangent.w*m.orientation.x);
    o.uv=float2(v.uv);o.color=float4(v.color);return o;
}
// Isolate vertex ABI and transform math before introducing gameplay materials.
fragment float4 pg4_rigid_fixture_fragment(PG4RigidVarying v [[stage_in]],constant uint& mode [[buffer(0)]]){
    if(mode==0)return float4(v.normal*0.5+0.5,v.tangent.w<0.0?0.25:0.75);
    if(mode==1)return float4(v.tangent.xyz*0.5+0.5,v.tangent.w<0.0?0.25:0.75);
    if(mode==2)return float4(v.uv,v.relative_world.z*0.125+0.5,1.0);
    return v.color;
}
// Prelighting subexpression only; caller must validate all material
// requirements and bind the original sampler. No gameplay pipeline uses it yet.
struct PG4Material{
    packed_float4 base;
    packed_float4 emissive;
    packed_float4 parameters;
    packed_float4 uv_rows[2];
    packed_float4 emissive_rule;
    packed_uint4 flags;
};
static_assert(sizeof(PG4Material)==112,"material ABI");
inline float2 pg4_material_uv(constant PG4Material& m,float2 uv){
    float4 p=float4(uv,1.0,0.0);
    return float2(dot(float4(m.uv_rows[0]),p),dot(float4(m.uv_rows[1]),p));
}
inline float4 pg4_material_color_allowed(PG4RigidVarying v,constant PG4Material& m,texture2d<float> diffuse,sampler source_sampler,uint allowed){
    if(m.flags.y!=allowed)discard_fragment();
    float4 texel=(m.flags.x&1u)!=0u?diffuse.sample(source_sampler,pg4_material_uv(m,v.uv)):float4(1.0);
    float4 c=float4(m.base)*v.color*texel;
    if((m.flags.x&2u)!=0u&&c.a<m.parameters.x)discard_fragment();
    return float4(c.rgb,1.0);
}
inline float4 pg4_material_color(PG4RigidVarying v,constant PG4Material& m,texture2d<float> diffuse,sampler source_sampler){return pg4_material_color_allowed(v,m,diffuse,source_sampler,0u);}
fragment float4 pg4_material_prelight(PG4RigidVarying v [[stage_in]],constant PG4Material& m [[buffer(0)]],texture2d<float> diffuse [[texture(0)]],sampler source_sampler [[sampler(0)]]){
    return pg4_material_color(v,m,diffuse,source_sampler);
}
inline PG4Matrix pg4_blend(const device PG4Matrix* palette,PG4Influence inf) {
    uint4 j=uint4(inf.joints);float4 w=float4(inf.weights);PG4Matrix m;
    for(uint i=0;i<4;i++) {
        m.row[i]=packed_float4(w.x*float4(palette[j.x].row[i])+w.y*float4(palette[j.y].row[i])
                           +w.z*float4(palette[j.z].row[i])+w.w*float4(palette[j.w].row[i]));
    }
    return m;
}
inline float3 pg4_normal(PG4Matrix m,float3 n) {
    float4 r0=float4(m.row[0]),r1=float4(m.row[1]),r2=float4(m.row[2]);
    float3 a=float3(r0.x,r1.x,r2.x),b=float3(r0.y,r1.y,r2.y),c=float3(r0.z,r1.z,r2.z);
    float3 x=cross(b,c),y=cross(c,a),z=cross(a,b);
    float det=dot(c,z);
    float3 t=det==0.0?n:(x*n.x+y*n.y+z*n.z)/det;
    float scale=max(abs(t.x),max(abs(t.y),abs(t.z)));
    return scale>0.0&&isfinite(scale)?normalize(t/scale):float3(0,0,1);
}
inline float3 pg4_particle_corner(PG4Particle p,float3 right,float3 up,uint corner) {
    float s=p.sin_cos.x,c=p.sin_cos.y,halfsize=p.center_half.w;
    float3 x=(right*c+up*s)*halfsize,y=(up*c-right*s)*halfsize;
    float2 sign=float2((corner==1||corner==2)?1.0:-1.0,corner>=2?1.0:-1.0);
    return float3(p.center_half.x,p.center_half.y,p.center_half.z)+(x*sign.x+y*sign.y);
}
inline float2 pg4_particle_uv(PG4Particle p,uint corner) {
    float4 r=float4(p.rect);
    return float2(r.x+((corner==1||corner==2)?r.y:0.0),r.z+(corner<2?r.w:0.0));
}
inline float pg4_attenuation(float distance_squared,float radius) {
    return saturate(1.0-distance_squared/(radius*radius));
}
inline float3 pg4_display(float3 x) {
    x=max(x,0.0);return select(1.055*pow(x,float3(1.0/2.4))-0.055,x*12.92,x<=0.0031308);
}
inline float3 pg4_linear(float3 x) {
    x=max(x,0.0);return select(pow((x+0.055)/1.055,float3(2.4)),x/12.92,x<=0.04045);
}
inline float3 pg4_diffuse(float3 albedo,float3 ambient,float3 direct,float2 weights) {
    return pg4_linear(min(pg4_display(albedo)*max(ambient*weights.x+direct*weights.y,0.0),1.0));
}
struct PG4SceneLight{
    packed_float4 position_range,direction_kind,color,cone;
    packed_uint4 flags;
};
struct PG4LightHeader{packed_float4 ambient_exposure;packed_uint4 counts;};
static_assert(sizeof(PG4SceneLight)==80,"scene light ABI");
static_assert(sizeof(PG4LightHeader)==32,"light header ABI");
inline float3 pg4_direct_diffuse(float3 n,float3 position,constant PG4LightHeader& header,constant PG4SceneLight* lights){
    float3 direct=float3(0.0);
    for(uint i=0;i<header.counts.x;i++){
        PG4SceneLight l=lights[i];
        // No shadow or volumetric visibility data in this subset.
        if(l.flags.x!=0u)discard_fragment();
        float k=0.0;
        if(l.direction_kind.w==0.0)k=saturate(dot(n,float3(l.direction_kind.xyz)));
        else if(l.direction_kind.w==1.0||l.direction_kind.w==2.0){
            float3 delta=float3(l.position_range.xyz)-position;
            float d2=dot(delta,delta),range=l.position_range.w;
            if(range<=0.0)discard_fragment();
            k=pg4_attenuation(d2,range)*saturate(dot(n,delta*rsqrt(max(d2,0.0001))));
            if(l.direction_kind.w==2.0){
                float cone=saturate(dot(-float3(l.direction_kind.xyz),pg4_safe_unit(delta))*l.cone.x+l.cone.y);
                k*=cone*cone;
            }
        }else discard_fragment();
        direct+=float3(l.color.xyz)*k;
    }
    return direct;
}
// Exposure-scaled legacy diffuse only, not full final-pixel shading.
// Source selection and shadow visibility must be supplied separately.
fragment float4 pg4_material_display_diffuse(PG4RigidVarying v [[stage_in]],
    constant PG4Material& m [[buffer(0)]],constant PG4LightHeader& header [[buffer(1)]],
    constant PG4SceneLight* lights [[buffer(2)]],
    texture2d<float> diffuse [[texture(0)]],sampler source_sampler [[sampler(0)]]){
    float4 c=pg4_material_color(v,m,diffuse,source_sampler);
    if((m.flags.x&4u)!=0u)return c;
    if(header.counts.x>36u||header.ambient_exposure.w<=0.0||any(header.counts.yzw!=uint3(0)))discard_fragment();
    float3 n=pg4_safe_unit(v.normal);
    if(dot(n,n)==0.0)discard_fragment();
    float3 direct=pg4_direct_diffuse(n,v.relative_world,header,lights);
    float exposure=header.ambient_exposure.w;
    return float4(pg4_diffuse(c.rgb,float3(header.ambient_exposure.xyz)*exposure,direct*exposure,float2(1.0)),1.0);
}
// Original MikkTSpace reconstruction: preserve the interpolated basis,
 // decode BC5 XY with a clamped radicand; flip DirectX green exactly once.
inline float3 pg4_mikk_normal(float3 n,float4 t,float3 texel,uint3 flags){
    float3 nt=texel*2.0-1.0;
    if(flags.x!=0u)nt.z=sqrt(max(1.0-dot(nt.xy,nt.xy),0.0));
    if(flags.y!=0u)nt.y=-nt.y;
    if(flags.z!=0u)nt=-nt;
    return pg4_safe_unit(nt.x*t.xyz+nt.y*t.w*cross(n,t.xyz)+nt.z*n);
}
struct PG4SurfaceDetail{packed_float4 normal,tangent,texel,view,light,params,dfg;packed_uint4 flags;};
static_assert(sizeof(PG4SurfaceDetail)==128,"surface detail ABI");
inline float4 pg4_display_specular(float3 n,float3 v,float3 l,float4 params,float4 dfg,float mask,bool masked){
    float3 h=pg4_safe_unit(v+l);
    float nv=max(dot(n,v),0.0001),nl=saturate(dot(n,l)),nh=saturate(dot(n,h));
    float rough=clamp(params.x,0.089,1.0);rough*=rough;
    float a2=rough*rough;
    float r=params.y*(masked?mask*0.5:1.0),f0=0.16*r*r;
    float k=rough/(1.0-nh*nh+nh*nh*a2);
    float d=k*k/M_PI_F;
    float vis=0.5/(nl*sqrt((nv-a2*nv)*nv+a2)+nv*sqrt((nl-a2*nl)*nl+a2));
    // The game's display branch fixes Fresnel at F0. DFG values are
    // explicitly supplied by the caller, not fabricated from a default.
    float fr=params.z*d*vis*f0*(1.0+f0*(1.0/(dfg.x+dfg.y)-1.0));
    return float4(d,vis,fr,fr*nl*pow(max(params.w*dfg.z,0.0),2.2));
}
kernel void pg4_surface_detail_fixture(const device PG4SurfaceDetail* inputs [[buffer(0)]],
    device float4* out [[buffer(1)]],constant uint& count [[buffer(2)]],uint id [[thread_position_in_grid]]){
    if(id>=count)return;
    PG4SurfaceDetail i=inputs[id];
    float3 n=pg4_mikk_normal(float3(i.normal.xyz),float4(i.tangent),float3(i.texel.xyz),uint3(i.flags.xyz));
    float r=i.params.y*(i.flags.w!=0u?i.texel.w*0.5:1.0);
    out[id*2]=float4(n,0.16*r*r);
    out[id*2+1]=pg4_display_specular(n,pg4_safe_unit(float3(i.view.xyz)),pg4_safe_unit(float3(i.light.xyz)),
        float4(i.params),float4(i.dfg),i.texel.w,i.flags.w!=0u);
}
struct PG4DetailUniform{packed_uint4 flags;packed_float4 dfg;};
static_assert(sizeof(PG4DetailUniform)==32,"detail uniform ABI");
// Bounded diagnostic subset: actual linear normal texture, diffuse for all
// admitted lights, directional-only dielectric specular, explicit DFG.
fragment float4 pg4_material_display_detail(PG4RigidVarying v [[stage_in]],
    constant PG4Material& m [[buffer(0)]],constant PG4LightHeader& header [[buffer(1)]],
    constant PG4SceneLight* lights [[buffer(2)]],constant PG4DetailUniform& detail [[buffer(3)]],
    texture2d<float> diffuse [[texture(0)]],texture2d<float> normal_map [[texture(1)]],
    sampler source_sampler [[sampler(0)]],sampler normal_sampler [[sampler(1)]]){
    uint mode=detail.flags.x;
    if(mode>2u||detail.flags.y>1u||detail.flags.z>1u||detail.flags.w!=0u||
       (detail.flags.y!=0u&&mode==0u))discard_fragment();
    float4 c=pg4_material_color_allowed(v,m,diffuse,source_sampler,mode==0u?0u:1u);
    if((m.flags.x&4u)!=0u)return c;
    if(header.counts.x>36u||header.ambient_exposure.w<=0.0||any(header.counts.yzw!=uint3(0)))discard_fragment();
    float4 texel=float4(0.5,0.5,1.0,1.0);
    float3 n=pg4_safe_unit(v.normal);
    if(mode!=0u){
        texel=normal_map.sample(normal_sampler,pg4_material_uv(m,v.uv));
        n=pg4_mikk_normal(v.normal,v.tangent,texel.rgb,uint3(mode==2u,(m.flags.x&32u)!=0u,0u));
    }
    if(dot(n,n)==0.0)discard_fragment();
    float exposure=header.ambient_exposure.w;
    float3 direct=pg4_direct_diffuse(n,v.relative_world,header,lights);
    float3 color=pg4_diffuse(c.rgb,float3(header.ambient_exposure.xyz)*exposure,direct*exposure,float2(1.0));
    if(detail.flags.z!=0u){
        if(detail.dfg.x<=0.0||detail.dfg.y<=0.0||m.parameters.z!=0.0)discard_fragment();
        float3 view=pg4_safe_unit(-v.relative_world);
        for(uint i=0;i<header.counts.x;i++){
            PG4SceneLight l=lights[i];
            if(l.direction_kind.w!=0.0)continue; // local highlights not admitted in this fixture
            float3 toward=float3(l.direction_kind.xyz);
            float4 params=float4(m.parameters.y,m.parameters.w,1.0,1.0);
            float4 dfg=float4(detail.dfg.x,detail.dfg.y,1.0,0.0);
            float fr=pg4_display_specular(n,view,toward,params,dfg,texel.a,detail.flags.y!=0u).z;
            color+=fr*saturate(dot(n,toward))*pow(max(float3(l.color.xyz)*exposure,0.0),float3(2.2));
        }
    }
    return float4(color,1.0);
}
// Live directional-only dielectric highlight diagnostic using the actual
// legacy F_AB LUT. No supplied fixture coefficients or local specular guess.
fragment float4 pg4_live_display_specular(PG4RigidVarying v [[stage_in]],
    constant PG4Material& m [[buffer(0)]],constant PG4LightHeader& header [[buffer(1)]],
    constant PG4SceneLight* lights [[buffer(2)]],constant PG4DetailUniform& detail [[buffer(3)]],
    texture2d<float> diffuse [[texture(0)]],texture2d<float> normal_map [[texture(1)]],
    texture2d<float> dfg [[texture(2)]],sampler source_sampler [[sampler(0)]],
    sampler normal_sampler [[sampler(1)]],sampler dfg_sampler [[sampler(2)]]){
    uint mode=detail.flags.x;
    if(mode>2u||detail.flags.y>1u||(detail.flags.y!=0u&&mode!=1u)||m.parameters.z!=0.0)discard_fragment();
    float4 c=pg4_material_color_allowed(v,m,diffuse,source_sampler,mode==0u?0u:1u);
    if((m.flags.x&4u)!=0u)return c;
    if(header.counts.x>4u||header.ambient_exposure.w<=0.0||any(header.counts.yzw!=uint3(0)))discard_fragment();
    float4 texel=float4(0.5,0.5,1.0,1.0);
    float3 n=pg4_safe_unit(v.normal);
    if(mode!=0u){texel=normal_map.sample(normal_sampler,pg4_material_uv(m,v.uv));n=pg4_mikk_normal(v.normal,v.tangent,texel.rgb,uint3(mode==2u,(m.flags.x&32u)!=0u,0u));}
    if(dot(n,n)==0.0)discard_fragment();
    float exposure=header.ambient_exposure.w;
    float3 direct=pg4_direct_diffuse(n,v.relative_world,header,lights);
    float3 color=pg4_diffuse(c.rgb,float3(header.ambient_exposure.xyz)*exposure,direct*exposure,float2(1.0));
    float3 view=pg4_safe_unit(-v.relative_world);
    float nv=max(dot(n,view),0.0001);
    float2 fab=dfg.sample(dfg_sampler,float2(nv,m.parameters.y),level(0.0)).rg;
    if(!all(isfinite(fab))||any(fab<0.0)||fab.x+fab.y<=0.0)discard_fragment();
    for(uint i=0;i<header.counts.x;i++){
        PG4SceneLight l=lights[i];if(l.direction_kind.w!=0.0)discard_fragment();
        float3 toward=float3(l.direction_kind.xyz);
        float nl=saturate(dot(n,toward));if(nl<=0.0)continue;
        float fr=pg4_display_specular(n,view,toward,float4(m.parameters.y,m.parameters.w,1.0,1.0),float4(fab,1.0,0.0),texel.a,detail.flags.y!=0u).z;
        color+=fr*nl*pow(max(float3(l.color.xyz)*exposure,0.0),float3(2.2));
    }
    return float4(color,1.0);
}
// Live source diagnostic only: actual texture binding and tangent frame.
 // No assumed light exposure, DFG or shadow visibility.
fragment float4 pg4_live_normal_diagnostic(PG4RigidVarying v [[stage_in]],constant PG4Material& m [[buffer(0)]],
    constant uint& xy [[buffer(1)]],texture2d<float> diffuse [[texture(0)]],
    texture2d<float> normal_map [[texture(1)]],sampler source_sampler [[sampler(0)]],sampler normal_sampler [[sampler(1)]]){
    float4 c=pg4_material_color_allowed(v,m,diffuse,source_sampler,1u);
    if(xy>1u||dot(v.normal,v.normal)<1e-8||dot(v.tangent.xyz,v.tangent.xyz)<1e-8||abs(v.tangent.w)<0.5)discard_fragment();
    float3 texel=normal_map.sample(normal_sampler,pg4_material_uv(m,v.uv)).rgb;
    float3 n=pg4_mikk_normal(v.normal,v.tangent,texel,uint3(xy,(m.flags.x&32u)!=0u,0u));
    if(dot(n,n)<1e-8)discard_fragment();
    return float4(n*0.5+0.5,c.a);
}
inline float pg4_fog_share(float distance,float near_value,float far_value,float power,float strength) {
    float t=saturate((distance-near_value)/max(far_value-near_value,1.0));
    return (t>0.0?pow(t,power>0.0?power:1.0):0.0)*strength;
}
inline float pg4_reflection(float normal_dot_view,float reflectivity,float fresnel) {
    float schlick=0.02+0.98*pow(1.0-saturate(normal_dot_view),5.0);
    return saturate(reflectivity*mix(1.0,schlick,fresnel));
}
// Validation kernels use fixed output records. They will need a separate
// device comparison harness and validated buffer lengths before invocation.
// Host must dispatch no more than the declared count and provide all buffers.
kernel void pg4_particle_fixture(const device PG4Particle* particles [[buffer(0)]],
                                 constant float4* basis [[buffer(1)]],
                                 device float4* out [[buffer(2)]],
                                 constant uint& count [[buffer(3)]],
                                 uint i [[thread_position_in_grid]]) {
    if(i>=count)return;
    PG4Particle p=particles[i];
    for(uint c=0;c<4;c++) {
        out[i*8+c*2]=float4(pg4_particle_corner(p,basis[0].xyz,basis[1].xyz,c),1.0);
        out[i*8+c*2+1]=float4(pg4_particle_uv(p,c),0.0,0.0);
    }
}
kernel void pg4_skin_fixture(const device PG4Matrix* palette [[buffer(0)]],
                             const device PG4Influence* influences [[buffer(1)]],
                             const device float4* positions [[buffer(2)]],
                             const device float4* normals [[buffer(3)]],
                             device float4* out [[buffer(4)]],
                             constant uint2& limits [[buffer(5)]],
                             uint i [[thread_position_in_grid]]) {
    if(i>=limits.x)return;
    PG4Influence inf=influences[i];
    if(limits.y==0||limits.y>256||any(uint4(inf.joints)>=limits.y)) {
        out[i*2]=float4(0);out[i*2+1]=float4(0);return;
    }
    PG4Matrix m=pg4_blend(palette,inf);
    out[i*2]=pg4_apply(m,positions[i]);
    out[i*2+1]=float4(pg4_normal(m,normals[i].xyz),1.0);
}
kernel void pg4_math_fixture(constant PG4View& view [[buffer(0)]],
                             device float4* out [[buffer(1)]],
                             uint i [[thread_position_in_grid]]) {
    if(i!=0)return;
    out[0]=float4(pg4_attenuation(2500.0,100.0),pg4_fog_share(50.0,0.0,100.0,2.0,1.0),
                  pg4_reflection(1.0,1.0,1.0),pg4_reflection(0.0,1.0,1.0));
    out[1]=float4(pg4_diffuse(float3(1.0),float3(0.5),float3(0.0),float2(1.0)),1.0);
    out[2]=pg4_clip(view,float3(view.camera_origin.x,view.camera_origin.y,view.camera_origin.z)+float3(1,2,3));
}

// Ordinary camera-facing particle draw: six vertex IDs, one 56-byte
// instance per quad, no expanded CPU vertex/index stream. The fixture
// supplies a camera-relative view and orthonormal basis. Render state and
// material ordering are explicit host responsibilities.
struct PG4ParticleVarying{float4 position [[position]];float2 uv;float4 color;};
vertex PG4ParticleVarying pg4_particle_vertex(const device PG4Particle* particles [[buffer(0)]],
    constant float4* basis [[buffer(1)]],constant PG4View& view [[buffer(2)]],
    uint vertexID [[vertex_id]],uint instanceID [[instance_id]]){
    const uint corners[6]={0,1,2,0,2,3};
    PG4Particle p=particles[instanceID];uint c=corners[vertexID];
    return {pg4_clip(view,pg4_particle_corner(p,basis[0].xyz,basis[1].xyz,c)),pg4_particle_uv(p,c),float4(p.color)};
}
fragment float4 pg4_particle_fragment(PG4ParticleVarying in [[stage_in]],
    texture2d<float> atlas [[texture(0)]],sampler atlasSampler [[sampler(0)]],constant uint& mode [[buffer(0)]]){
    float4 src=atlas.sample(atlasSampler,in.uv)*in.color;
    if(mode==1)return float4(src.rgb*src.a,0.0);
    if(mode==2)return float4(src.rgb*src.a,src.a);
    return src;
}

// Indexed opaque skinning path. Immutable geometry and influence buffers;
// only the joint palette changes with pose. Source validates all lengths.
struct PG4SkinVarying{float4 position [[position]];float3 normal;};
vertex PG4SkinVarying pg4_skin_vertex(const device float4* positions [[buffer(0)]],
    const device float4* normals [[buffer(1)]],const device PG4Influence* influences [[buffer(2)]],
    const device PG4Matrix* palette [[buffer(3)]],constant PG4View& view [[buffer(4)]],
    constant uint& paletteCount [[buffer(5)]],uint id [[vertex_id]]){
    PG4Influence inf=influences[id];
    if(paletteCount==0||paletteCount>256||any(uint4(inf.joints)>=paletteCount))
        return {float4(0,0,-1,1),float3(0,0,1)};
    PG4Matrix m=pg4_blend(palette,inf);
    float4 p=pg4_apply(m,positions[id]);
    return {pg4_clip(view,p.xyz),pg4_normal(m,normals[id].xyz)};
}
fragment float4 pg4_skin_normal_fragment(PG4SkinVarying in [[stage_in]]){
    // Debug visualization of interpolated world normal, not a lit surface.
    return float4(in.normal*0.5+0.5,1.0);
}

// Two-pass fixture: a real depth attachment written by rasterization and
// sampled by the receiver. The light projection is deliberately identity;
// the future game adapter owns actual cascade transforms and map lifetimes.
struct PG4ShadowPosition{float4 position [[position]];};
vertex PG4ShadowPosition pg4_shadow_caster(constant float4& rect [[buffer(0)]],
    constant float& depth [[buffer(1)]],uint id [[vertex_id]]){
    const uint corners[6]={0,1,2,0,2,3};uint c=corners[id];
    return {float4((c==1||c==2)?rect.z:rect.x,c>=2?rect.w:rect.y,depth,1.0)};
}
struct PG4LightVarying{float4 position [[position]];float3 world;};
vertex PG4LightVarying pg4_light_receiver(constant float4* p [[buffer(0)]],uint id [[vertex_id]]){
    const float2 xy[3]={float2(-1,-1),float2(3,-1),float2(-1,3)};
    float3 world=float3(xy[id],p[8].y);
    return {float4(world,1),world};
}
inline float3 pg4_local_display(float3 world,float3 normal,float4 position_range,float3 rgb,
    bool spot,float4 axis_inner,float outer){
    float3 d=position_range.xyz-world;float d2=dot(d,d);
    float3 toward=d*rsqrt(max(d2,0.0001));
    float cone=1.0;
    if(spot){
        float3 unitToward=d2>0.0?d*rsqrt(d2):float3(0);
        float t=saturate((-dot(axis_inner.xyz,unitToward)-outer)/(axis_inner.w-outer));
        cone=t*t;
    }
    return rgb*(pg4_attenuation(d2,position_range.w)*saturate(dot(normal,toward))*cone);
}
fragment float4 pg4_light_fragment(PG4LightVarying in [[stage_in]],constant float4* p [[buffer(0)]],
    depth2d<float> shadow [[texture(0)]]){
    constexpr sampler compareSampler(coord::normalized,address::clamp_to_edge,filter::nearest,compare_func::greater_equal);
    float2 uv=float2(in.world.x*0.5+0.5,0.5-in.world.y*0.5);
    float visibility=shadow.sample_compare(compareSampler,uv,in.world.z);
    float3 n=float3(0,0,1);
    float3 direct=p[2].rgb*visibility;
    direct+=pg4_local_display(in.world,n,p[3],p[4].rgb,false,p[7],p[8].x);
    direct+=pg4_local_display(in.world,n,p[5],p[6].rgb,true,p[7],p[8].x);
    // Diagnostic alpha exposes exact shadow visibility, not material opacity.
    return float4(pg4_diffuse(p[0].rgb,p[1].rgb,direct,float2(1)),visibility);
}

// Synthetic opaque and mirror images written by actual raster passes.
// This tests attachment ordering and composition, not mirror camera projection.
struct PG4Screen{float4 position [[position]];};
vertex PG4Screen pg4_screen_vertex(uint id [[vertex_id]]){
    const float2 xy[3]={float2(-1,-1),float2(3,-1),float2(-1,3)};
    return {float4(xy[id],0,1)};
}
fragment float4 pg4_water_source(PG4Screen in [[stage_in]],constant uint& mirror [[buffer(0)]]){
    uint x=uint(in.position.x),y=uint(in.position.y);
    float3 c=mirror!=0?float3(180-3*y,32+5*x,64+4*y):float3(32+5*x,64+3*y,200-4*x);
    return float4(c/255.0,1);
}
fragment float4 pg4_water_composite(PG4Screen in [[stage_in]],constant float4* p [[buffer(0)]],
    constant uint& mode [[buffer(1)]],texture2d<float> opaque [[texture(0)]],
    texture2d<float> reflection [[texture(1)]]){
    constexpr sampler nearestSampler(coord::normalized,address::clamp_to_edge,filter::nearest);
    float2 size=float2(opaque.get_width(),opaque.get_height());
    float2 uv=in.position.xy/size;bool above=mode==0;
    float depth=above?5.0+80.0*uv.x:10.0+70.0*uv.y;
    float ray=above?depth+20.0:depth;
    float distance=20.0+p[6].z*uv.y;
    float d=saturate((depth-p[2].x)/max(p[2].y-p[2].x,1.0));
    float r=saturate((ray-p[2].x)/max(p[2].y-p[2].x,1.0));
    float opacity=r;float3 tint=float3(1);
    if(above&&p[2].y>max(p[2].x,0.0)){
        float column=smoothstep(max(p[2].x,0.0),p[2].y,depth);
        opacity+=(1.0-r)*r*column;opacity=1.0-(1.0-opacity)*(1.0-r);
        float3 hue=p[0].rgb/max(max(p[0].r,max(p[0].g,p[0].b)),0.001);
        tint=mix(hue*0.62,float3(1),exp(-ray/90.0));
    }
    if(above)opacity*=saturate(p[2].z);
    float3 body=mix(p[0].rgb,p[1].rgb,d);
    float scale=saturate(min(ray,distance)/200.0)*0.08;
    float2 halfPixel=0.5/size;
    float2 refrUV=clamp(uv+float2(p[6].x,-p[6].y)*scale,halfPixel,1.0-halfPixel);
    float3 transmitted=opaque.sample(nearestSampler,refrUV).rgb*tint;
    float fr=above?pg4_reflection(uv.y,p[3].x,p[3].y):1.0-smoothstep(0.62,0.70,saturate(uv.y));
    float3 reflected=above?reflection.sample(nearestSampler,uv).rgb:body;
    float edge=above?saturate(ray/80.0):1.0;
    float a=(1.0-fr)*opacity;
    float alpha=(fr+a)*edge;
    float3 straight=((fr*reflected+a*body)*edge)/max(alpha,0.0001);
    float share=pg4_fog_share(distance,p[5].x,p[5].y,p[5].z,p[5].w);
    float3 fogged=above?pow(mix(pow(max(straight,0.0),float3(1.0/2.2)),pow(p[4].rgb,float3(1.0/2.2)),share),float3(2.2)):mix(straight,p[4].rgb,share);
    return float4(fogged*alpha+transmitted*(1.0-alpha),1.0);
}

// Source post.wesl bright_hdr, blur_step and contrast-adaptive sharpening.
// Neutral grading and explicitly selected RGB Reinhard in this fixture.
fragment float4 pg4_hdr_source(PG4Screen in [[stage_in]]){
    uint x=uint(in.position.x),y=uint(in.position.y);
    float3 c=float3(0.125+float(x)/64.0,0.25+float(y)/64.0,0.5);
    if(x>=12&&x<16&&y>=12&&y<16)c=float3(24,12,3);
    else if(x>=20&&x<24&&y>=4&&y<8)c=float3(10,2,0.5);
    return float4(c,1);
}
fragment float4 pg4_hdr_bright(PG4Screen in [[stage_in]],texture2d<float> source [[texture(0)]],constant float4& p [[buffer(0)]]){
    constexpr sampler smp(coord::normalized,address::clamp_to_edge,filter::linear);
    float2 texel=1.0/float2(source.get_width(),source.get_height());
    float2 uv=in.position.xy*texel*4.0;
    float3 c=float3(0);
    for(uint i=0;i<4;i++){
        float2 o=float2(float(i&1)*2.0-1.0,float(i>>1)*2.0-1.0)*texel;
        float3 s=source.sample(smp,uv+o).rgb;
        c+=s*min(1.0,16.0/max(max(s.r,max(s.g,s.b)),0.0001));
    }
    c*=0.25;float m=max(c.r,max(c.g,c.b)),k=max(p.y,0.0001);
    float soft=clamp(m-p.x+k,0.0,2.0*k);
    return float4(c*(max(soft*soft/(4.0*k),m-p.x)/max(m,0.0001)),1);
}
fragment float4 pg4_hdr_blur(PG4Screen in [[stage_in]],texture2d<float> source [[texture(0)]],constant uint& axis [[buffer(0)]]){
    constexpr sampler smp(coord::normalized,address::clamp_to_edge,filter::linear);
    float2 size=float2(source.get_width(),source.get_height()),uv=in.position.xy/size;
    float2 texel=(axis==0?float2(1,0):float2(0,1))/size;
    const float w[5]={0.1964,0.1748,0.1232,0.0688,0.0304};
    float3 c=source.sample(smp,uv).rgb*w[0];
    for(uint i=1;i<5;i++){float2 o=texel*float(i);c+=(source.sample(smp,uv+o).rgb+source.sample(smp,uv-o).rgb)*w[i];}
    return float4(c/(w[0]+2.0*(w[1]+w[2]+w[3]+w[4])),1);
}
fragment float4 pg4_hdr_resolve(PG4Screen in [[stage_in]],texture2d<float> source [[texture(0)]],texture2d<float> glow [[texture(1)]],constant float& strength [[buffer(0)]]){
    constexpr sampler smp(coord::normalized,address::clamp_to_edge,filter::linear);
    float2 uv=in.position.xy/float2(source.get_width(),source.get_height());
    float3 c=max(source.read(uint2(in.position.xy)).rgb+glow.sample(smp,uv).rgb*strength,0.0);
    return float4(c/(1.0+c),1);
}
fragment float4 pg4_ldr_sharpen(PG4Screen in [[stage_in]],texture2d<float> source [[texture(0)]],constant float& strength [[buffer(0)]]){
    int2 xy=int2(in.position.xy),limit=int2(source.get_width(),source.get_height())-1;
    float4 src=source.read(uint2(xy));float3 c=src.rgb;
    float3 n=source.read(uint2(clamp(xy+int2(0,-1),int2(0),limit))).rgb;
    float3 s=source.read(uint2(clamp(xy+int2(0,1),int2(0),limit))).rgb;
    float3 w=source.read(uint2(clamp(xy+int2(-1,0),int2(0),limit))).rgb;
    float3 e=source.read(uint2(clamp(xy+int2(1,0),int2(0),limit))).rgb;
    float3 lo=min(c,min(min(n,w),min(e,s))),hi=max(c,max(max(n,w),max(e,s)));
    float3 diff=hi-lo;float contrast=max(diff.r,max(diff.g,diff.b));
    float amount=strength*0.25*(1.0-smoothstep(0.1,0.6,contrast));
    return float4(clamp(c+(4.0*c-n-w-e-s)*amount,lo*0.85,hi*1.15),src.a);
}

// Water occupies a real reverse-depth plane in the unified LDR fixture.
// Keep opaque depth loaded and disable writes for the transparent pass.
vertex PG4Screen pg4_water_plane(uint id [[vertex_id]]){
    const float2 xy[3]={float2(-1,-1),float2(3,-1),float2(-1,3)};
    return {float4(xy[id],0.75,1)};
}

// The unified final attachment is linear display-referred RGBA8.
// Hardware performs the linear-to-sRGB conversion at the drawable.
// No diagnostic readback or CPU image participates in presentation.
fragment float4 pg4_present_fragment(PG4Screen in [[stage_in]],texture2d<float> output [[texture(0)]],constant float2& drawableSize [[buffer(0)]]){
    constexpr sampler smp(coord::normalized,address::clamp_to_edge,filter::nearest);
    return float4(output.sample(smp,in.position.xy/drawableSize).rgb,1.0);
}

// Textured inherited-pipeline ICB proof. Not a production material shader.
#include <metal_stdlib>
#include <metal_command_buffer>
using namespace metal;
struct PGTIOut { float4 position [[position]]; };
struct PGTIMaterial {
    texture2d<float> image [[id(0)]];
    sampler sample_state [[id(1)]];
};
vertex PGTIOut pgti_vertex(uint id [[vertex_id]]) {
    const float2 p[3]={float2(-1,-1),float2(3,-1),float2(-1,3)};
    return {float4(p[id],0.5,1.0)};
}
fragment float4 pgti_direct(PGTIOut in [[stage_in]],
    texture2d<float> image [[texture(0)]], sampler sample_state [[sampler(0)]]) {
    return image.sample(sample_state,in.position.xy/32.0);
}
fragment float4 pgti_direct_mask(PGTIOut in [[stage_in]],
    texture2d<float> image [[texture(0)]], sampler sample_state [[sampler(0)]]) {
    float4 c=image.sample(sample_state,in.position.xy/32.0);
    if(c.a<0.5) discard_fragment();
    return c;
}
fragment float4 pgti_argument(PGTIOut in [[stage_in]],
    constant PGTIMaterial& material [[buffer(0)]]) {
    return material.image.sample(material.sample_state,in.position.xy/32.0);
}
fragment float4 pgti_argument_mask(PGTIOut in [[stage_in]],
    constant PGTIMaterial& material [[buffer(0)]]) {
    float4 c=material.image.sample(material.sample_state,in.position.xy/32.0);
    if(c.a<0.5) discard_fragment();
    return c;
}
struct PGTICommands { command_buffer commands [[id(0)]]; };
struct PGTIIndexedArgs { uint index_count; uint instance_count; uint first_index; int base_vertex; uint first_instance; };
kernel void pgti_translate(device const PGTICommands* container [[buffer(0)]],
    device const PGTIIndexedArgs* args [[buffer(1)]],
    device ushort* indices [[buffer(2)]], uint tid [[thread_position_in_grid]]) {
    if(tid>=2) return;
    render_command cmd(container->commands,tid);
    cmd.reset();
    PGTIIndexedArgs a=args[tid];
    if(a.index_count==0||a.instance_count==0||a.first_index>3||a.index_count>3-a.first_index) return;
    cmd.draw_indexed_primitives(primitive_type::triangle,a.index_count,
        indices+a.first_index,a.instance_count,a.base_vertex,a.first_instance);
}
