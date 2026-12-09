-- An array of arrays holds the elements of every array it collects: non-null where a CHECK keeps
-- each one's so. Grouped by row, each aggregate collects one array, as arrays of one shape stack.
select
  array_agg(tags) as tags,
  array_agg(scores) filter (where scores is not null) as scores,
  array_agg(l) filter (where l is not null) as labels,
  array_agg(loose) filter (where loose is not null) as loose,
  array_agg(other) filter (where other is not null) as other,
  array[tags, tags] as pair
from posts
group by id
