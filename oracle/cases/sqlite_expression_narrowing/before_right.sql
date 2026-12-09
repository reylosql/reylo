select coalesce(d.a, d.b) as x from docs d join docs e on coalesce(d.a, d.b) = e.a right join docs f on f.id = e.id
