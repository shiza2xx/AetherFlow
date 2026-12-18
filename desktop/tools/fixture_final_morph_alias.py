"""Synthetic compact Blender regression for reimported skinned morph mesh labels.
Run stock Blender with scripts auto-execution disabled in an empty scratch directory.
"""
import bpy,pathlib,math,bmesh
bpy.ops.wm.read_factory_settings(use_empty=True)
rigdata=bpy.data.armatures.new("Join Audit Rig")
rig=bpy.data.objects.new("Join Audit Rig",rigdata)
bpy.context.collection.objects.link(rig)
bpy.context.view_layer.objects.active=rig
rig.select_set(True)
bpy.ops.object.mode_set(mode="EDIT")
bones=[]
for i in range(6):
    bone=rigdata.edit_bones.new(f"Joint{i:02}")
    bone.head=(0,0,i*.22)
    bone.tail=(0,0,(i+1)*.22)
    if i: bone.parent=bones[-1]
    bones.append(bone)
bpy.ops.object.mode_set(mode="OBJECT")
pose=rig.pose.bones["Joint02"]
pose.rotation_mode="XYZ"
pose.rotation_euler=(0,0,0); pose.keyframe_insert(data_path="rotation_euler",frame=1)
pose.rotation_euler=(.15,.20,.35); pose.keyframe_insert(data_path="rotation_euler",frame=21)
rig.animation_data.action.name="Exact join audit gesture"
for i,(name,color) in enumerate((("Rigged Body Part",(0.04,.32,.71,1)),("Rigged Trim Part",(.82,.36,.085,1)))):
    bpy.ops.mesh.primitive_cube_add(size=1.0,location=(i*1.70,0,0))
    obj=bpy.context.object
    obj.name=name
    bm=bmesh.new(); bm.from_mesh(obj.data); bmesh.ops.triangulate(bm,faces=list(bm.faces)); bm.to_mesh(obj.data); bm.free()
    obj.parent=rig
    mat=bpy.data.materials.new(name+" material")
    mat.use_nodes=True
    mat.node_tree.nodes.get("Principled BSDF").inputs["Base Color"].default_value=color
    nodes=mat.node_tree.nodes
    shader=nodes.get("Principled BSDF")
    for role,colors in (
        ("Albedo",[color,(color[0]*.64,color[1]*.31,color[2]*.84,1)]),
        ("Normal",[(.5,.5,1,1),(.55,.51,.998,1)]),
    ):
        img=bpy.data.images.new(name+" "+role,width=16,height=16)
        img.pixels=[c for y in range(16) for x in range(16) for c in colors[(x//4+y//4)%2]]
        img.pack()
        tex=nodes.new("ShaderNodeTexImage");tex.image=img
        if role=="Normal":
            img.colorspace_settings.name="Non-Color"
            n=nodes.new("ShaderNodeNormalMap")
            mat.node_tree.links.new(tex.outputs["Color"],n.inputs["Color"])
            mat.node_tree.links.new(n.outputs["Normal"],shader.inputs["Normal"])
        else:
            mat.node_tree.links.new(tex.outputs["Color"],shader.inputs["Base Color"])
    obj.data.materials.append(mat)
    mod=obj.modifiers.new("Audit Rig","ARMATURE")
    mod.object=rig
    weights=[.45,.25,.18,.1199,.00007,.00003] if i==0 else [.42,.23,.19,.1599,.00003,.00007]
    for j,w in enumerate(weights):
        g=obj.vertex_groups.new(name=f"Joint{j:02}")
        g.add(list(range(len(obj.data.vertices))),w,"REPLACE")
obj=bpy.data.objects["Rigged Body Part"]
obj.data.name="Distinct body PD mesh data"
obj.shape_key_add(name="Basis")
key=obj.shape_key_add(name="Exact corrective",from_mix=False)
key.data[0].co.x+=0.12
keys=obj.data.shape_keys
keys.animation_data_create()
action=rig.animation_data.action
slot=action.slots.new(id_type='KEY',name=keys.name)
keys.animation_data.action=action
keys.animation_data.action_slot=slot
for frame,val in [(1,0.0),(11,0.28),(21,0.0)]:
    key.value=val
    key.keyframe_insert(data_path="value",frame=frame)
bpy.context.scene.frame_start=1
bpy.context.scene.frame_end=21
bpy.context.scene.frame_set(1)
bpy.context.preferences.filepaths.save_version=0
assert "FINISHED" in bpy.ops.wm.save_as_mainfile(filepath=str(pathlib.Path.cwd()/"approved-rig.blend"),compress=False)
