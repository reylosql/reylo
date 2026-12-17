select e->>'$.kind' as k, e->'$.kind' as j, json_unquote(e->'$.kind') as u, json_object('k', e->>'$.kind') as o from esc
