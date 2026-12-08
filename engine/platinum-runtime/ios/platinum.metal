#include <metal_stdlib>
using namespace metal;
struct Params { float time; float aspect; float grid; float reserved; };
struct Varying { float4 position [[position]]; half3 color; };
vertex Varying platinum_vertex(const device float4 *vertices [[buffer(0)]],
    constant Params &p [[buffer(1)]], uint v [[vertex_id]], uint i [[instance_id]]) {
    float3 pos=vertices[v].xyz;
    float angle=p.time*0.7+float(i%19)*0.19;
    float c=cos(angle), s=sin(angle);
    float3 rotated=float3(c*pos.x+s*pos.z,pos.y,-s*pos.x+c*pos.z);
    float b=0.45+0.3*sin(p.time*0.35+float(i%13));
    float cb=cos(b),sb=sin(b);
    rotated=float3(rotated.x,cb*rotated.y-sb*rotated.z,sb*rotated.y+cb*rotated.z);
    uint g=uint(p.grid);
    float step=1.72/p.grid;
    float2 cell=(float2(float(i%g),float(i/g))+0.5)*step-0.86;
    float z=3.0+rotated.z*0.55*step;
    float aspect=max(p.aspect,0.1);
    float2 xy=(cell+rotated.xy*step*0.37)*float2(min(1.0,1.0/aspect),min(1.0,aspect));
    Varying out;
    // Positive camera depth, Metal clip depth 0..w.
    out.position=float4(xy*3.0,z*1.01-0.10,z);
    float3 rgb=0.25+0.65*abs(rotated);
    out.color=half3(rgb*float3(0.9,0.8+0.2*sin(float(i)),1.0));
    return out;
}
fragment half4 platinum_fragment(Varying in [[stage_in]]) { return half4(in.color,1.0h); }

// Explicit 64-byte world_asset ABI; packed vector fields avoid float3 padding.
struct WorldVertex {
    packed_float3 position; packed_float3 normal; packed_float4 tangent;
    packed_float2 uv; packed_float4 color;
};
struct WorldVarying { float4 position [[position]]; float2 uv; float4 color; };
vertex WorldVarying platinum_world_vertex(const device WorldVertex *vertices [[buffer(0)]],uint v [[vertex_id]]) {
    WorldVarying o; o.position=float4(float3(vertices[v].position),1.0);
    o.uv=float2(vertices[v].uv); o.color=float4(vertices[v].color); return o;
}
fragment float4 platinum_world_fragment(WorldVarying in [[stage_in]],texture2d<float> diffuse [[texture(0)]],constant float &cutoff [[buffer(0)]]) {
    constexpr sampler s(coord::normalized,address::clamp_to_edge,filter::nearest,mip_filter::nearest);
    float4 c=diffuse.sample(s,in.uv,level(2.0))*in.color;
    if(c.a<cutoff)discard_fragment();
    return c;
}
