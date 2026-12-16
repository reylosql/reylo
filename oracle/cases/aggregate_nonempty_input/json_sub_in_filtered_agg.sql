select json_agg(json_build_object('id', c.id, 'best', (select max(v.x) from (values (1)) v (x) where v.x > c.tier))) filter (where c.id is not null) as j from customers c
