select l.v from e l where (l.parent, l.inserted_at) = (select x.id, x.inserted_at from d x where x.id = l.parent order by x.inserted_at limit 1)
