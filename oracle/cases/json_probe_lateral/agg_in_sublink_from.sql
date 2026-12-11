select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d, 'n', (select z.c from (select count(e.id) as c) z)) as j from other e join other f on f.a = p.d) o
