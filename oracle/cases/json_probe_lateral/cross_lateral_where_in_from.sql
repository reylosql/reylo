select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e cross join lateral (select 1 as one where p.d is not null) z) o
