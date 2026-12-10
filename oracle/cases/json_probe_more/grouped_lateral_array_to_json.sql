select o.j from docs p cross join lateral (select array_to_json(array_agg(e.a)) as j from other e group by e.b) o
