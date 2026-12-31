#version 330 core
in vec4 rgb;
in vec3 viewpos;
in vec3 world_pos;
uniform bool project_view;
uniform mat4 camera_view;
uniform vec4 intrinsics;
uniform sampler2D camera_color;
uniform sampler2D camera_depth;
uniform bool native_hd;
uniform sampler2D camera_uv;
uniform sampler2D camera_original;
in float depth;
uniform int mode;
uniform float clip_y;
uniform bool gap_overlay;
uniform vec2 range;
uniform vec3 aspect;
out vec4 result;

const vec3 purple = vec3(.46,.15,.96);
const vec3 paper = vec3(.98,.965,1.);
vec3 studio_surface() {
    // Derive the face normal from the scanned geometry in scaled view space.
    vec3 scaled = viewpos * aspect;
    vec3 area = cross(dFdx(scaled), dFdy(scaled));
    float area_sq = dot(area, area);
    vec3 normal = vec3(0., 0., 1.);
    if (area_sq > 1e-20) normal = area * inversesqrt(area_sq);

    const vec3 eye = vec3(0., 0., 1.);
    vec3 key = normalize(vec3(-.38, .65, .8));
    vec3 fill = normalize(vec3(.72, .15, .66));
    float diffuse = .29 + .57 * max(dot(normal, key), 0.)
                        + .13 * max(dot(normal, fill), 0.);
    float facing = clamp(dot(normal, eye), 0., 1.);
    float highlight = pow(max(dot(normal, normalize(key + eye)), 0.), 24.);
    float edge = (1. - facing) * (1. - facing);
    return clamp(paper * diffuse + vec3(.08, .075, .085) * highlight
                 + vec3(.065, .069, .085) * edge, 0., 1.);
}

// Project the last tracked observation only onto visible, matching geometry.
vec3 reproject(vec3 base) {
    vec3 p = (camera_view * vec4(world_pos,1.)).xyz;
    float z = -p.z;
    if(z < .1) return base;
    vec2 pixel = vec2(p.x,-p.y) * intrinsics.xy / z + intrinsics.zw;
    vec2 uv = (pixel + .5) / vec2(640.,480.);
    if(any(lessThan(uv,vec2(.002))) || any(greaterThan(uv,vec2(.998)))) return base;
    float measured = textureLod(camera_depth,uv,0.).r * 65.535;
    float tolerance = .009 + .003 * z*z;
    float weight = 1. - smoothstep(tolerance*.45,tolerance,abs(z-measured));
    vec3 color = textureLod(camera_color,uv,0.).rgb;
    if(max(max(color.r,color.g),color.b)<.015) return base;
    if(native_hd) {
        vec2 registered = textureLod(camera_uv,uv,0.).rg;
        vec2 nearest = texelFetch(camera_uv,ivec2(uv*vec2(640.,480.)),0).rg;
        // Never interpolate through an occlusion or invalid registration.
        if(all(greaterThan(nearest,vec2(0.))) && distance(registered,nearest)<.003)
            color=textureLod(camera_original,registered,0.).rgb;
    }
    return mix(base,color,.82*weight);
}
void main(){
    if(world_pos.y>clip_y) discard;
if(gap_overlay){
result=vec4(.78,.29,1.,1.);
return;
}
    float t=clamp((depth-range.x)/(range.y-range.x),0.,1.);
    vec3 ramp=mix(paper,purple,smoothstep(0.,.54,t));
    ramp=mix(ramp,vec3(.13,.07,.23),smoothstep(.54,1.,t));
    float lum=dot(rgb.rgb,vec3(.2126,.7152,.0722));

    vec3 col=rgb.rgb;
 if(mode==0 && project_view) col=reproject(col);
    if(mode==1) col=studio_surface();
    if(mode==2) col=ramp;
    if(mode==3) col=rgb.rgb;
    if(mode==4) col=mix(vec3(.34,.35,.37),paper,.18+.6*lum);


    result=vec4(col,1.);
}
