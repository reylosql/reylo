select r->>'$.kind' as k, json_object('k', r->'$.kind') as v from odd
