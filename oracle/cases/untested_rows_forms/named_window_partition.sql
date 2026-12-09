select o.x from docs p cross join lateral (select p.d as x, row_number() over w as r from other e where p.d = 'k' window w as (partition by count(*))) o
