select o.j from docs p cross join lateral (select jsonb_build_object('x', array_append(array_agg(e.id), p.n)) as j from other e join other f on f.a = p.d and p.n is not null) o
