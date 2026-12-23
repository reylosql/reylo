select jsonb_build_object(kind, 'x', kind || '2', 'y') as doc, jsonb_object_agg(kind, 'z') as held from payment group by kind
