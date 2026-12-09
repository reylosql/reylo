select array_agg(tags) as tags from shadowed group by id
