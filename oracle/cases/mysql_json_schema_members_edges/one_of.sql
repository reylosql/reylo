select o->>'$.kind' as k, json_object('k', o->>'$.kind', 'j', o->'$.kind') as v from odd
