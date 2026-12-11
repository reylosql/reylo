select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e, lateral (select 1 as one where p.d = 'k') z) o
