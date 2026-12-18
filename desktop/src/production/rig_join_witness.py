"""Independent closed join check across the exact source, joined BLEND and GLB.
Weights are part of each oriented triangle corner, not inferred from an
object name, topology vertex count, total influence count or the worker log.
"""
import collections
import hashlib
import json
from pathlib import Path
import bpy


def rounded(v,places=6):
    return round(float(v),places) or 0.

def digest(value):
    return hashlib.sha256(json.dumps(value,sort_keys=True,separators=(",",":"),allow_nan=False).encode()).hexdigest()

def material_maps(material, mesh):
    """Exact packed maps for the explicit PBR subset; no unseen node links."""
    tree=material.node_tree
    bsdfs=[n for n in tree.nodes if n.type=="BSDF_PRINCIPLED"]
    if len(bsdfs)!=1:
        raise ValueError("Rig join map witness requires one Principled shader.")
    shader=bsdfs[0]
    known={}
    seen=set()
    for role in ("Base Color","Normal","Alpha","Roughness","Metallic","Emission Color"):
        links=shader.inputs[role].links
        if not links:
            continue
        if len(links)!=1:
            raise ValueError("Ambiguous source material role.")
        link=links[0]
        branch=""
        if role=="Normal":
            if link.from_node.type!="NORMAL_MAP" or link.from_node.space!="TANGENT":
                raise ValueError("Rig join normal texture must use a tangent Normal Map.")
            node=link.from_node
            if len(node.inputs["Color"].links)!=1 or node.inputs["Strength"].links:
                raise ValueError("Unsupported computed normal strength or map.")
            branch="normal:"+str(rounded(node.inputs["Strength"].default_value))
            link=node.inputs["Color"].links[0]
        if link.from_node.type=="SEPARATE_COLOR" and role in ("Roughness","Metallic"):
            node=link.from_node
            if node.mode!="RGB" or len(node.inputs["Color"].links)!=1:
                raise ValueError("Invalid packed material channel.")
            branch="separate:"+link.from_socket.name
            link=node.inputs["Color"].links[0]
        tex=link.from_node
        if tex.type!="TEX_IMAGE" or tex.image is None or not tex.image.packed_file:
            raise ValueError("Unsupported or unpacked source material map.")
        seen.add(tex.name)
        uv_links=tex.inputs["Vector"].links
        if uv_links:
            uv,=uv_links
            if uv.from_node.type!="UVMAP":
                raise ValueError("Computed Texture Coordinate nodes are outside the exact rig join.")
            index=mesh.uv_layers.find(uv.from_node.uv_map)
            if index<0: raise ValueError("The material uses an unknown UV map.")
        else:
            if not len(mesh.uv_layers):raise ValueError("The texture has no declared UV map.")
            index=0
        known[role]=(hashlib.sha256(tex.image.packed_file.data).hexdigest(),index,
                     tex.image.colorspace_settings.name,link.from_socket.name,branch)
    if seen!={node.name for node in tree.nodes if node.type=="TEX_IMAGE"}:
        raise ValueError("A source material image belongs to an unsupported texture role.")
    return known

def read(path):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if path.suffix==".blend":
        assert "FINISHED" in bpy.ops.wm.open_mainfile(filepath=str(path),load_ui=False,use_scripts=False)
    else:
        assert "FINISHED" in bpy.ops.import_scene.gltf(filepath=str(path),merge_vertices=False)
    if bpy.data.libraries or bpy.data.texts or any(o.type not in ("MESH","ARMATURE","EMPTY")
               for o in bpy.context.scene.objects):
        raise ValueError("Only closed local armature and mesh objects are supported.")
    if any(i.source != "VIEWER" and (not i.packed_file or i.library) for i in bpy.data.images):
        raise ValueError("Every source texture needs a local packed image.")
    objects=[o for o in bpy.context.scene.objects if o.type=="MESH"]
    rigs=[o for o in bpy.context.scene.objects if o.type=="ARMATURE"]
    if len(rigs)!=1 or not objects or len(rigs[0].constraints):
        raise ValueError("Expected exactly one closed, unconstrained rig.")
    rig=rigs[0]
    if path.suffix==".glb":
        # Blender creates bone gizmo geometry while importing a skin. It is
        # not a glTF mesh; the separate GLB JSON audit verifies exactly one.
        gizmos={b.custom_shape for b in rig.pose.bones if b.custom_shape}
        objects=[o for o in objects if o not in gizmos]
    bones={b.name:(b.parent.name if b.parent else None,
                   tuple(rounded(v) for r in b.matrix_local for v in r)) for b in rig.data.bones}
    mats=set()
    material_details={}
    bindings={}
    seen_meshes={}
    binding={}
    minw=1.
    maxw=0
    total=0
    for o in objects:
        arm=[m.object for m in o.modifiers if m.type=="ARMATURE"]
        if arm!=[rig] or len(o.modifiers)!=1 or o.data.shape_keys or o.data.color_attributes or o.animation_data:
            raise ValueError("Unexpected mesh state, separate animation, morphs or modifiers.")
        m=o.data
        if len(m.uv_layers)>2:
            raise ValueError("At most two UV sets for exact round-trip are supported.")
        names=[g.name for g in o.vertex_groups]
        verts=[]
        normal=o.matrix_world.to_3x3().inverted().transposed()
        for v in m.vertices:
            row={names[g.group]:float(g.weight) for g in v.groups if g.weight>0}
            if not row or set(row).difference(bones):raise ValueError("Unweighted or incorrectly bound source vertex.")
            s=sum(row.values())
            maxw=max(maxw,len(row))
            minw=min(minw,*row.values())
            # Preserve BLEND raw weights separately from normalized GLB weights.
            verts.append((tuple(sorted((k,rounded(w,8)) for k,w in row.items())),
                          tuple(sorted((k,rounded(w/s,7)) for k,w in row.items()))))
        m.calc_loop_triangles()
        total+=len(m.loop_triangles)
        if total>150000:raise ValueError("Rigged face verification budget exceeded.")
        for tri in m.loop_triangles:
            mat=o.material_slots[tri.material_index].material.name if o.material_slots else ""
            mats.add(mat)
            if mat and mat not in material_details:
                active=o.material_slots[tri.material_index].material
                if active.library or active.node_tree is None:
                    raise ValueError("Unverified external or unsupported material.")
                # Verify role binding to Principled nodes when sockets carry images.
                from asset_working_copy import tree_state
                material_details[mat]=tree_state(active.node_tree)
            if mat:
                active=o.material_slots[tri.material_index].material
                if mat not in bindings:
                    bindings[mat]=material_maps(active,m)
                elif getattr(m,"name") not in seen_meshes.get(mat,set()):
                    if bindings[mat]!=material_maps(active,m):
                        raise ValueError("The same material resolves to different UV bindings across joined meshes.")
                seen_meshes.setdefault(mat,set()).add(m.name)
            raw=[];normalized=[]
            for li in tri.loops:
                corner=m.loops[li]; v=m.vertices[corner.vertex_index]
                p=o.matrix_world @ v.co
                n=(normal @ m.corner_normals[li].vector).normalized()
                uv=tuple(rounded(x,5) for layer in m.uv_layers for x in layer.uv[li].vector)
                point=(tuple(rounded(x,5) for x in p),tuple(rounded(x,5) for x in n),uv)
                rows=verts[corner.vertex_index]
                raw.append((point,rows[0]))
                normalized.append((point,rows[1]))
            for kind,row in (("raw",raw),("normalized",normalized)):
                witness=min(tuple(row[i:]+row[:i]) for i in range(3))
                binding.setdefault(kind,collections.Counter())[(mat,witness)]+=1
    return {"meshCount":len(objects),"names":sorted(o.name for o in objects),"bones":bones,
        "raw":binding["raw"],"normalized":binding["normalized"],"materials":sorted(mats),
        "materialGraphs":material_details,"mapBindings":bindings,"triangles":total,"minimumPositive":minw,"maxInfluences":maxw}
