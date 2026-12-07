"""Small side-effect-free Blender graph predicates shared with Stage 14."""
def surface_shader(material):
    if not material.use_nodes or not material.node_tree:
        return None
    outputs = [n for n in material.node_tree.nodes
               if n.type == "OUTPUT_MATERIAL" and n.is_active_output]
    if len(outputs) != 1:
        return None
    socket = outputs[0].inputs.get("Surface")
    if socket and len(socket.links) == 1 and socket.links[0].from_node.type == "BSDF_PRINCIPLED":
        return socket.links[0].from_node
    return None


def tangent_map(link):
    node = link.from_node
    return node if node.type == "NORMAL_MAP" and node.space == "TANGENT" else None


def color_image(link):
    node = link.from_node
    return node if node.type == "TEX_IMAGE" and link.from_socket.name == "Color" else None
