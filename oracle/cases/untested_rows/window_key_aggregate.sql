select o.x from docs p cross join lateral (select p.a as x, row_number() over (order by count(*)) as r from other e where p.a = 'k') o
