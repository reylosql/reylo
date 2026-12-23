select b->>'$.$ref' as r, b->>'$.enum' as e, b->>'$.type' as ty, b->>'$.required' as q, b->>'$.$id' as i, json_object('r', b->'$.$ref', 'e', b->>'$.enum') as o from odd
