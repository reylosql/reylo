select o.x from docs p cross join lateral (select p.d as x, pg_catalog.count(*) as c from other e where p.d = 'k') o
