select array_agg(e.a) as xs from other e join docs p on p.a = e.a
