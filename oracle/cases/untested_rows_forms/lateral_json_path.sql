select o.x from docs p cross join lateral (select p.j ->> 'n' as x, count(*) as c from other e where p.j ->> 'n' is not null) o
