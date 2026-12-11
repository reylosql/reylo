select coalesce(:x, coalesce(coalesce(null, :y), 1.5)) as v
