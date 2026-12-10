select p.a, (select o.j from other g cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.a)) as j where p.a is not null) o limit 1) as j from docs p group by rollup (p.a)
