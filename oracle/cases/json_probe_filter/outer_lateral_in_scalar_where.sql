select p.id, (select o.j from other g cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.a) filter (where p.id > 0)) as j where g.a is not null) o limit 1) as j from docs p group by p.id
