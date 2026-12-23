select json_object(kind, 'x', kind || '2', 'y') as doc, json_group_object(kind, 'z') as held from payment group by kind
