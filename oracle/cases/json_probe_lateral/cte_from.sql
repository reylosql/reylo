with c as (select id from other) select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from c join other f on f.a = p.d) o
