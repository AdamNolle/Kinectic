#version 330 core
in vec4 rgb;
in vec3 viewpos;
in float depth;
uniform int mode;
uniform bool gap_overlay;
uniform vec2 range;
uniform vec3 aspect;
out vec4 result;

const vec3 purple = vec3(.46,.15,.96);
const vec3 paper = vec3(.98,.965,1.);
const vec3 black = vec3(.035,.029,.048);

void main(){
if(gap_overlay){
result=vec4(.78,.29,1.,1.);
return;
}
    vec3 normal=normalize(cross(dFdx(viewpos*aspect),dFdy(viewpos*aspect)));
    float light=clamp(dot(normal,normalize(vec3(-.38,.65,.8))),0.,1.);
    float t=clamp((depth-range.x)/(range.y-range.x),0.,1.);
    vec3 ramp=mix(paper,purple,smoothstep(0.,.54,t));
    ramp=mix(ramp,vec3(.13,.07,.23),smoothstep(.54,1.,t));
    float lum=dot(rgb.rgb,vec3(.2126,.7152,.0722));

    vec3 col=rgb.rgb;
    if(mode==1) col=mix(vec3(.17,.16,.19),paper,light*.85+.08);
    if(mode==2) col=ramp;
    if(mode==3) col=rgb.rgb;
    if(mode==4) col=mix(vec3(.34,.35,.37),paper,.18+.6*lum);


    result=vec4(col,1.);
}
