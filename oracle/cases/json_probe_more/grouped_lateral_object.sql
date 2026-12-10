select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(e.a), 'k', e.b) as j from other e where e.a is not null group by e.b) o
