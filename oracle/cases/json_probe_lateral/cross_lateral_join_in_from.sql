select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e cross join lateral (select 1 as one from other g join other h on h.a = p.d) z) o
