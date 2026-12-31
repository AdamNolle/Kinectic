"""Render the Kinectic icon with Blender, with no external textures or Python packages.

blender --background --factory-startup --python tools/render_icon.py -- [--preview]
"""
import argparse
import math
from pathlib import Path
import struct
import sys
import tempfile

import bpy
from mathutils import Matrix, Quaternion, Vector


ROOT = Path(__file__).resolve().parents[1]
LENS_X = -0.38
LED_X = 1.00


def material(name, color, roughness, metal=0.0, coat=0.0):
    mat = bpy.data.materials.new(name)
    mat.diffuse_color = (*color, 1.0)
    mat.use_nodes = True
    shader = mat.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = (*color, 1.0)
    shader.inputs["Metallic"].default_value = metal
    shader.inputs["Roughness"].default_value = roughness
    shader.inputs["Coat Weight"].default_value = coat
    shader.inputs["Coat Roughness"].default_value = 0.145
    return mat, shader


def grain(mat, shader, scale, roughness, bump):
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    noise = nodes.new("ShaderNodeTexNoise")
    noise.inputs["Scale"].default_value = scale
    noise.inputs["Detail"].default_value = 2.0
    ramps = nodes.new("ShaderNodeMapRange")
    ramps.inputs["To Min"].default_value, ramps.inputs["To Max"].default_value = roughness
    links.new(noise.outputs["Fac"], ramps.inputs["Value"])
    links.new(ramps.outputs["Result"], shader.inputs["Roughness"])
    surface = nodes.new("ShaderNodeBump")
    surface.inputs["Strength"].default_value = 0.17
    surface.inputs["Distance"].default_value = bump
    links.new(noise.outputs["Fac"], surface.inputs["Height"])
    links.new(surface.outputs["Normal"], shader.inputs["Normal"])


def mesh(name, vertices, faces, mat, smooth=False):
    data = bpy.data.meshes.new(name)
    data.from_pydata(vertices, [], faces)
    data.update()
    item = bpy.data.objects.new(name, data)
    bpy.context.collection.objects.link(item)
    item.data.materials.append(mat)
    for face in item.data.polygons:
        face.use_smooth = smooth
    return item


def lathe(name, center, profile, mat, segments=144):
    vertices, faces = [], []
    for radius, z in profile:
        for step in range(segments):
            angle = step * math.tau / segments
            vertices.append((center[0] + radius * math.cos(angle),
                             center[1] + radius * math.sin(angle), z))
    for ring in range(len(profile) - 1):
        for i in range(segments):
            a = ring * segments + i
            b = ring * segments + (i + 1) % segments
            faces.append((a, b, b + segments, a + segments))
    return mesh(name, vertices, faces, mat, smooth=True)


def rounded_shell(name, size, radius, z, mat, bevel):
    x, y = (v * .5 for v in size[:2])
    outline = []
    for corner, (cx, cy) in enumerate(((x-radius, y-radius), (-x+radius, y-radius),
                                        (-x+radius, -y+radius), (x-radius, -y+radius))):
        for i in range(25):
            angle = (corner + i / 24) * math.pi / 2
            outline.append((cx + radius * math.cos(angle), cy + radius * math.sin(angle)))
    n = len(outline)
    vertices = [(a, b, z + dz) for dz in (-size[2]/2, size[2]/2) for a, b in outline]
    faces = [tuple(reversed(range(n))), tuple(range(n, n*2))]
    faces.extend((i, (i+1) % n, (i+1) % n + n, i + n) for i in range(n))
    item = mesh(name, vertices, faces, mat)
    edges = item.modifiers.new("Molded edge radius", "BEVEL")
    edges.width, edges.segments = bevel, 5
    edges.affect = "EDGES"
    item.modifiers.new("Weighted face normals", "WEIGHTED_NORMAL")
    return item


def glass(name, color, roughness, ior):
    mat, shader = material(name, color, roughness, coat=0.35)
    shader.inputs["Transmission Weight"].default_value = 1.0
    shader.inputs["IOR"].default_value = ior
    return mat


def optic(name, center, radius, height, crown, mat, rear_crown=0.0):
    # The apex retains a tiny radius for consistent smooth normals.
    profile = [(0.0001, height + crown)]
    profile.extend((radius * (i / 22), height + crown * (1.0 - (i / 22)**2))
                   for i in range(1, 23))
    profile.extend((max(.0001, radius * (i / 16)), height - .035 + rear_crown * (1 - (i / 16)**2))
                   for i in range(16, -1, -1))
    profile.append(profile[0])
    return lathe(name, center, list(reversed(profile)), mat)


def light(name, location, target, color, power, width, height):
    data = bpy.data.lights.new(name, "AREA")
    data.color, data.energy = color, power
    data.shape, data.size, data.size_y = "RECTANGLE", width, height
    obj = bpy.data.objects.new(name, data)
    bpy.context.collection.objects.link(obj)
    obj.location = location
    obj.rotation_euler = (Vector(target) - obj.location).to_track_quat("-Z", "Y").to_euler()


def iris(center, blade_materials, opening=0.137, radius=0.39, blades=9):
    for index in range(blades):
        start = index * math.tau / blades
        vertices = []
        for r, angle in [(opening, start + .11), (opening, start + .79),
                         (radius, start + .95), (radius, start + .24),
                         (radius * .78, start - .15)]:
            vertices.append((center[0] + r * math.cos(angle),
                             center[1] + r * math.sin(angle), .398 + index * .00015))
        mesh(f"Iris blade {index + 1:02d}", vertices, [(4, 3, 2, 1, 0)],
             blade_materials[index % len(blade_materials)])


def model():
    polymer, polymer_shader = material("Graphite polycarbonate", (.016, .019, .027), .32, .1, .32)
    grain(polymer, polymer_shader, 360, (.22, .36), .008)
    crown, crown_shader = material("Piano-black molded front", (.009, .012, .019), .26, .17, .3)
    grain(crown, crown_shader, 460, (.18, .30), .0035)
    seam, _ = material("Housing seam", (.003, .004, .007), .39, .03)
    anodized, anodized_shader = material("Anodized graphite lens barrel", (.039, .043, .058), .25, .74, .22)
    grain(anodized, anodized_shader, 270, (.20, .32), .0035)
    lip, _ = material("Fine machined lens rim", (.105, .112, .148), .22, .89, .2)
    ceramic, _ = material("Black internal ceramic", (.011, .008, .018), .37, .33)
    deepest, _ = material("Light trap", (.003, .0025, .007), .48, .10)
    iris_materials = [
        material(f"Iris coating {i}", (.045 * k, .028 * k, .081 * k), .27, .73, .12)[0]
        for i, k in enumerate((.78, 1.0, 1.23))
    ]
    violet_coat = glass("Violet antireflection coated front element", (.86, .76, .99), .068, 1.49)
    inner_glass = glass("Internal optical group", (.72, .53, .94), .10, 1.52)
    led_glass, led_shader = material("Green light pipe", (.04, .44, .013), .23, .22, .4)
    led_shader.inputs["Emission Color"].default_value = (.011, 1.0, .001, 1)
    led_shader.inputs["Emission Strength"].default_value = .95
    led_trim, _ = material("Stepped indicator collar", (.031, .043, .034), .23, .80)

    rounded_shell("Rounded Kinect body", (3.31, 2.86, .48), .48, -.20, polymer, .09)
    rounded_shell("Case split", (3.30, 2.85, .115), .47, .023, seam, .025)
    rounded_shell("Glossy faceplate", (3.29, 2.84, .23), .46, .148, crown, .078)

    center = (LENS_X, .035)
    lathe("Outer lens recess", center, [(1.09, .26), (1.055, .291), (1.005, .30),
                                       (.958, .272), (.933, .257), (.923, .27)], seam)
    lathe("Lens mount bevel", center, [(1.042, .281), (1.021, .313), (.984, .321),
                                      (.956, .303), (.927, .288), (.889, .285)], anodized)
    lathe("Machined glint", center, [(1.014, .315), (1.003, .323), (.990, .323),
                                    (.978, .319)], lip)
    lathe("Focus barrel", center, [(.943, .296), (.920, .347), (.892, .361),
                                   (.815, .359), (.782, .337), (.772, .322)], anodized)
    for index in range(7):
        r = .818 + index * .016
        lathe(f"Machined concentric scoring {index + 1}", center,
              [(r, .360), (r-.003, .363), (r-.007, .361)],
              ceramic if index % 2 == 0 else lip)
    lathe("Front optics compression ring", center, [(.817, .360), (.797, .410), (.766, .429),
                                                  (.736, .428), (.720, .403)], seam)
    lathe("Thread inside compression ring", center, [(.774, .428), (.762, .431),
                                                      (.751, .429), (.744, .423)], anodized)
    lathe("Optics well", center, [(.723, .414), (.697, .380), (.640, .345),
                                (.500, .342), (.392, .389), (.0001, .390)], deepest)
    for index in range(5):
        r = .50 + index * .047
        lathe(f"Optical baffle step {index + 1}", center,
              [(r, .365), (r-.008, .369), (r-.016, .362)], ceramic)
    iris(center, iris_materials)
    optic("Recessed inner glass", center, .193, .402, .055, inner_glass)
    optic("Convex cover optic", center, .728, .408, .185, violet_coat, rear_crown=.142)

    led = (LED_X, .157)
    lathe("Green indicator socket", led, [(.208, .261), (.175, .288), (.142, .299),
                                         (.119, .268), (.0001, .269)], seam, 72)
    lathe("Green indicator trim", led, [(.177, .288), (.152, .302), (.138, .303),
                                       (.127, .288)], led_trim, 72)
    optic("Green status LED", led, .127, .29, .040, led_glass)
    indicator = bpy.data.lights.new("LED spill on recess", "POINT")
    indicator.color, indicator.energy, indicator.shadow_soft_size = (.12, 1, .025), .15, .08
    obj = bpy.data.objects.new(indicator.name, indicator)
    bpy.context.collection.objects.link(obj)
    obj.location = (led[0], led[1], .358)

def setup_scene(size, preview):
    bpy.ops.object.select_all(action="SELECT")
    bpy.ops.object.delete(use_global=False)
    model()
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    scene.cycles.samples = 14 if preview else 48
    scene.cycles.use_denoising = True
    scene.cycles.adaptive_threshold = .042 if preview else .022
    scene.cycles.max_bounces = 8
    scene.cycles.transmission_bounces = 6
    cycles = bpy.context.preferences.addons["cycles"].preferences
    for backend in ("OPTIX", "CUDA"):
        try:
            cycles.compute_device_type = backend
            cycles.refresh_devices()
            if any(device.type == backend for device in cycles.devices):
                for device in cycles.devices:
                    device.use = device.type == backend
                scene.cycles.device = "GPU"
                break
        except (TypeError, RuntimeError):
            continue

    camera_data = bpy.data.cameras.new("Macro camera")
    camera = bpy.data.objects.new(camera_data.name, camera_data)
    bpy.context.collection.objects.link(camera)
    scene.camera = camera
    camera.location = (.56, -.39, 6.5)
    back = (camera.location - Vector((-.012, .02, .26))).normalized()
    right = Vector((0, 1, 0)).cross(back).normalized()
    up = back.cross(right)
    camera.rotation_mode = "QUATERNION"
    camera.rotation_quaternion = Matrix((right, up, back)).transposed().to_quaternion() @ Quaternion((0, 0, 1), math.radians(7))
    camera_data.type = "ORTHO"
    camera_data.ortho_scale = 3.61

    scene.world.use_nodes = True
    bg = scene.world.node_tree.nodes.get("Background")
    bg.inputs["Color"].default_value = (.093, .104, .155, 1)
    bg.inputs["Strength"].default_value = .30
    light("Wide overhead softbox", (-2.7, 3.1, 5.3), (-.6, .1, .25), (.87, .92, 1), 375, 4.0, 2.0)
    light("Royal-purple sweep", (.8, -2.25, 3.6), (-.4, .0, .4), (.36, .09, 1), 125, 3.2, .77)
    light("Left edge strip", (-3.5, -.35, 2.1), (-.8, .0, .25), (.47, .55, 1), 155, .55, 3.4)
    light("Upper window streak", (1.25, 2.4, 3.05), (-.44, .1, .42), (.72, .72, 1), 75, 2.1, .20)
    light("Right edge bounce", (3.5, 1.6, 1.95), (.92, .0, .23), (.58, .69, 1), 118, 1.65, 3.0)

    scene.render.resolution_x = scene.render.resolution_y = size
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = True
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGBA"
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.look = "AgX - Medium High Contrast"
    scene.view_settings.exposure = .18
    return scene


def save_ico(path, raster):
    # Container entries hold ordinary RGBA PNGs, which Windows supports.
    images = []
    render = bpy.data.images.load(str(raster), check_existing=False)
    with tempfile.TemporaryDirectory() as temp:
        for size in (16, 24, 32, 48, 64, 128, 256):
            output = Path(temp) / f"{size}.png"
            thumb = render.copy()
            thumb.scale(size, size)
            thumb.filepath_raw = str(output)
            thumb.file_format = "PNG"
            thumb.save()
            images.append((size, output.read_bytes()))
            bpy.data.images.remove(thumb)
    bpy.data.images.remove(render)
    cursor = 6 + 16 * len(images)
    entries = bytearray()
    for size, image in images:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), cursor)
        cursor += len(image)
    with path.open("wb") as out:
        out.write(struct.pack("<HHH", 0, 1, len(images)))
        out.write(entries)
        for _, image in images:
            out.write(image)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--preview", action="store_true")
    options = parser.parse_args(sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else [])
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    scene = setup_scene(384 if options.preview else 1024, options.preview)
    raster = target / "lens-icon-preview.png" if options.preview else ROOT / "assets" / "lens.png"
    scene.render.filepath = str(raster)
    if not options.preview:
        bpy.context.preferences.filepaths.save_version = 0
        bpy.ops.wm.save_as_mainfile(filepath=str(target / "lens-icon.blend"), compress=True)
    bpy.ops.render.render(write_still=True)
    if not options.preview:
        save_ico(ROOT / "assets" / "lens.ico", raster)


if __name__ == "__main__":
    main()
