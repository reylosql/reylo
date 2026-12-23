select p->>'$.kind' as k, p->'$.kind' as j, p->>'$.zz' as z, p->>'$.kx' as kx, p->>'$.other' as other, json_object('k', p->'$.kind', 'o', p->>'$.other') as v from odd
