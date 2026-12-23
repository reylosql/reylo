select a->>'$.kind' as k, a->'$.kind' as j, json_object('k', a->>'$.kind', 'j', a->'$.kind') as o from odd
