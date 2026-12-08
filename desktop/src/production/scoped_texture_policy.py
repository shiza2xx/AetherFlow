"""Fail-closed comparison of object and packed-image evidence for Workbench."""
from copy import deepcopy


def require(condition, message):
    if not condition:
        raise ValueError(message)


def exact_targets(targets):
    require(isinstance(targets, list) and 1 <= len(targets) <= 128
            and all(isinstance(n, str) and 0 < len(n) <= 255 and n.strip() == n
                    and all(c.isprintable() for c in n) for n in targets)
            and len(set(targets)) == len(targets),
            "Declare exact, unique mesh target objects.")
    return set(targets)


def packed_environment(libraries, external, images, instances=False):
    require(not libraries, "Linked Blender libraries are not supported by scoped texture audit.")
    require(not external, "External Blender dependencies are not supported by scoped texture audit.")
    require(not instances, "Object instancing is outside the scoped texture audit contract.")
    for image in images:
        if image["type"] in {"RENDER_RESULT", "COMPOSITING"} and not image["users"]:
            continue
        require(image["source"] == "FILE" and image["packed"] and image["packedCount"] == 1,
                "Only single packed file images are allowed in scoped texture audit: " + image["name"])


def owner_closure(start, inverted_users):
    """Return all object consumers and unmodeled consumers, fail closed."""
    pending, seen, objects, opaque = [start], set(), set(), set()
    intermediates = {"Material", "ShaderNodeTree", "Mesh"}
    while pending:
        record = pending.pop()
        if record in seen:
            continue
        seen.add(record)
        for consumer in inverted_users.get(record, ()):
            kind, name = consumer
            if kind == "Object":
                objects.add(name)
            elif kind in intermediates:
                pending.append(consumer)
            else:
                opaque.add(consumer)
    return objects, opaque


def assert_owners(snapshot, kind, name, targets, require_target=True):
    objects, opaque = owner_closure((kind, name), snapshot["users"])
    require(not opaque and objects <= targets and (bool(objects) or not require_target),
            f"Unchanged objects or unsupported dependencies use {kind} {name}.")


def masked_target(row, allowed):
    out = deepcopy(row)
    for material in out.get("materials", []) + out.get("dataMaterials", []):
        if not material:
            continue
        for node in material["nodes"]:
            if (material["name"], node["index"]) in allowed:
                image = node.get("image")
                require(bool(image), "The selected texture socket does not have a packed image.")
                # Packed payload and datablock name may change; all socket routes,
                # image dimensions, format, color space and channels stay exact.
                for field in ("name", "payloadSHA256", "payloadBytes"):
                    image.pop(field, None)
    return out


def compare(before, after, targets, changes):
    selected = exact_targets(targets)
    source, candidate = before["objects"], after["objects"]
    require(source.keys() == candidate.keys(), "Object membership changed during texture repair.")
    require(all(before[key] == after[key] for key in ("activeMeshes", "activeScene", "sceneMembership")),
            "Scene membership changed during texture repair.")
    require(selected <= before["activeMeshes"] and
            all(source[n]["type"] == candidate[n]["type"] == "MESH" for n in selected),
            "Every declared target must exist as a mesh in the saved scene.")
    require(before["animation"] == after["animation"], "Rig or animation changed in texture repair.")
    require(changes, "No permitted texture replacement was detected.")

    allowed, affected_images = set(), set()
    for change in changes:
        left, right = change["before"], change["after"]
        key = left["material"], left["index"]
        require(key not in allowed and key == (right["material"], right["index"])
                and left["channel"] == right["channel"]
                and left["channel"] in {"base-color", "normal"},
                "Texture scope must refer to one exact Base Color or Normal socket.")
        allowed.add(key)
        for snapshot in (before, after):
            assert_owners(snapshot, "Material", key[0], selected)
        affected_images.update((change["imageBefore"], change["imageAfter"]))

    for name in source:
        if name in selected:
            require(masked_target(source[name], allowed) == masked_target(candidate[name], allowed),
                    "Protected properties changed on target: " + name)
        else:
            require(source[name] == candidate[name], "Protected object changed: " + name)

    for image in before["images"].keys() | after["images"].keys():
        if before["images"].get(image) == after["images"].get(image):
            continue
        require(image in affected_images, "An undeclared packed image changed: " + image)
        for snapshot in (before, after):
            if image not in snapshot["images"]:
                continue
            assert_owners(snapshot, "Image", image, selected, require_target=False)
            require(snapshot["imageBindings"].get(image, set()) <= allowed,
                    "The edited packed image also binds to a protected or indirect socket: " + image)

    changed = sorted(n for n in selected if source[n] != candidate[n])
    require(changed, "The declared targets do not contain an audited texture change.")
    return changed
