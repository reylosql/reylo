select o.j from docs p cross join lateral (select jsonb_agg(e.b) over () as j from other e group by e.b) o
