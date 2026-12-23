select a->>'$.kind' as ak, a->>'$.z' as az, b->>'$.kind' as bk, c->>'$.kind' as ck, json_object('a', a->'$.kind', 'b', b->'$.kind', 'c', c->'$.kind') as o from dr
