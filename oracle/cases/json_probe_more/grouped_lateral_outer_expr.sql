select o.j from docs p cross join lateral (select jsonb_build_object('x', upper(p.d), 'n', count(*)) as j from other e where p.d is not null group by e.b) o
