select o.j from docs p cross join lateral (select json_array(p.d, count(*) null on null) as j from other e join other f on f.a = p.d) o
