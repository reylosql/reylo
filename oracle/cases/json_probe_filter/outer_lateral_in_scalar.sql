select p.id, (select o.j from other g cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.a) filter (where p.a is not null)) as j where g.id = 1) o) as j from docs p group by p.id
