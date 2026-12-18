select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d || json_array(select count(*) from items)::text) as j, count(*) as c from holdings e where p.d = 'k') o
