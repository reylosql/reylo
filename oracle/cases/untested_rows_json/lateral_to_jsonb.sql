select o.j from docs p cross join lateral (select to_jsonb(p.d) as j, count(*) as c from other e where p.d = 'k') o
