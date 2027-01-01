// SPDX-License-Identifier: MPL-2.0
// Scaled square kernel. u=(mix,texel width,texel height,radius), w:ring weights.
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform vec4 u;
uniform vec4 w;
uniform vec4 tint;
void main(){
 vec4 sample0=texture2D(uSampler,vTextureCoord);
 vec4 sum=sample0*w.x;
 float weight=w.x;
 for(int j=-3;j<=3;j++){
  for(int i=-3;i<=3;i++){
   int ring=max(abs(i),abs(j));
   if(ring>0 && float(ring)<=u.w){
    float k=ring==1?w.y:(ring==2?w.z:w.w);
    vec2 d=vec2(float(i),float(j))*u.yz;
    sum+=texture2D(uSampler,vTextureCoord+d)*k;
    weight+=k;
   }
  }
 }
 gl_FragColor=mix(sample0,(weight>0.0?sum/weight:sample0)*tint,u.x);
}
