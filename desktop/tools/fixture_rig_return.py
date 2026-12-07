"""Non-production skeletal fixture from the exported manual rig-source FBX."""
import sys
from pathlib import Path
import bpy
from mathutils import Vector

args = sys.argv[sys.argv.index("--") + 1:]
source, out = map(Path, args[:2])
multi = len(args) == 3 and args[2] == "multi"
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.fbx(filepath=str(source),use_anim=False)
meshes=sorted([o for o in bpy.context.scene.objects if o.type=="MESH"],key=lambda o:o.name)
points=[o.matrix_world @ v.co for o in meshes for v in o.data.vertices]
lo=min(p.z for p in points);hi=max(p.z for p in points)
h=hi-lo
center=Vector(((min(p.x for p in points)+max(p.x for p in points))/2,
               (min(p.y for p in points)+max(p.y for p in points))/2,0))
armature=bpy.data.armatures.new("QA_Armature")
rig=bpy.data.objects.new("QA_Armature",armature)
bpy.context.scene.collection.objects.link(rig)
bpy.ops.object.select_all(action="DESELECT")
rig.select_set(True);bpy.context.view_layer.objects.active=rig
bpy.ops.object.mode_set(mode="EDIT")
parent=None
extras=[f"QA_Extra_{i}" for i in range(3)] if multi else []
for name,a,b in [("QA_Root",0,.43),("QA_Spine",.43,.79),("QA_Head",.79,1.)]:
    bone=armature.edit_bones.new(name);bone.head=center+Vector((0,0,lo+a*h));bone.tail=center+Vector((0,0,lo+b*h))
    if parent is not None:bone.parent=parent;bone.use_connect=True
    parent=bone
for index,name in enumerate(extras):
    bone=armature.edit_bones.new(name);bone.head=center+Vector((0,0,lo+.48*h));bone.tail=center+Vector((.12*h+.03*h*index,0,lo+.6*h))
    bone.parent=armature.edit_bones["QA_Spine"]
bpy.ops.object.mode_set(mode="OBJECT")
for obj in meshes:
    pose=obj.matrix_world.copy()
    obj.parent=rig;obj.matrix_world=pose
    bone_name="QA_Head" if obj.name in ("Atelier_head","Atelier_head_hardware","Atelier_bonnet","Atelier_hair") else "QA_Root" if obj.name=="Atelier_lower_body" else "QA_Spine"
    vg=obj.vertex_groups.new(name=bone_name);vg.add(list(range(len(obj.data.vertices))),1.,"REPLACE")
    if multi:
        subset = list(range(0, len(obj.data.vertices), 3))
        vg.add(subset, .42, "REPLACE")
        rest = [n for n in ("QA_Root", "QA_Spine", "QA_Head", *extras) if n != bone_name]
        for name, value in zip(rest, (.20,.14,.10,.08,.06)):
            x=obj.vertex_groups.new(name=name);x.add(subset,value,"REPLACE")
    mod=obj.modifiers.new("QA Skin","ARMATURE");mod.object=rig
bpy.context.scene.frame_set(1);bpy.context.view_layer.update()
for obj in meshes:obj.select_set(True)
bpy.ops.export_scene.fbx(filepath=str(out/"offline-rig-return.fbx"),use_selection=True,
    object_types={"ARMATURE","MESH"},use_mesh_modifiers=False,add_leaf_bones=False,bake_anim=False,
    axis_forward="-Z",axis_up="Y")
bpy.ops.export_scene.gltf(filepath=str(out/"offline-rig-return.glb"),export_format="GLB",
    use_selection=True,export_animations=False,export_skins=True,export_morph=False)

if multi:
    sys.exit(0)

# Negative fixtures share the same baseline but must never become candidates.
chosen = next(o for o in meshes if o.name == "Atelier_head")
groups = [(v.group, v.weight) for v in chosen.data.vertices[0].groups]
for group, _ in groups:
    chosen.vertex_groups[group].remove([0])
bpy.ops.export_scene.fbx(filepath=str(out/"offline-rig-unweighted.fbx"),use_selection=True,
    object_types={"ARMATURE","MESH"},use_mesh_modifiers=False,add_leaf_bones=False,bake_anim=False,
    axis_forward="-Z",axis_up="Y")
for group, weight in groups:
    chosen.vertex_groups[group].add([0],weight,"REPLACE")
chosen.data.vertices[0].co += Vector((.1,.2,.3))
chosen.data.update()
bpy.ops.export_scene.fbx(filepath=str(out/"offline-rig-shifted.fbx"),use_selection=True,
    object_types={"ARMATURE","MESH"},use_mesh_modifiers=False,add_leaf_bones=False,bake_anim=False,
    axis_forward="-Z",axis_up="Y")
