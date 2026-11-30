void main() {
    vec2 p = gl_FragCoord.xy / vScreenSize * 2.0 - 1.0;
    float bass = vAudio.x;
    float mids = vAudio.y;
    float phase = vTime;
    float reaction = vReact.x + vReact.y + vReact.z;
    float sway = sin(p.y * 5.5 + phase * 2.5);
    vec2 q = p - vec2(0.15 + 0.09 * sway, 0.0);
    float radius = length(q * vec2(1.05, 0.89));
    float shell = 0.60 + 0.07 * sway + 0.06 * bass + 0.07 * reaction;
    float edge = abs(radius - shell);
    float outer = 1.0 - smoothstep(0.03, 0.29, edge);
    float rim = 1.0 - smoothstep(0.0, 0.065 + mids * 0.022, edge);
    float fill = 1.0 - smoothstep(0.22, 0.77, radius);
    float tint = 0.5 + 0.5 * sin(5.0 * p.x - 3.0 * p.y + phase);
    vec3 color = mix(vColor[1], vColor[2], tint);
    color = mix(color, vec3(1.0), rim * (0.24 + mids * 0.16));
    waveColor = vec4(color, clamp(0.65 * outer + 0.27 * fill + 0.22 * rim, 0.0, 0.95));
}
