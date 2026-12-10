select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d, 'n', (select 1 where count(e.id) >= 0)) as j from other e join other f on f.a = p.d) o
