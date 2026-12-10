select o.x from docs p cross join lateral (select p.d as x, case when true then count(*) end as c from other e where p.d = 'k') o
