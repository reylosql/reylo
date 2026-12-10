select array_agg(p.j ->> 'n') as xs from docs p join other e on p.j ->> 'n' = e.a
