select c as customer, array_agg(c.home) over () as homes, c.embedding <-> :embedding as distance
from customers c
where c.moods && :moods and (c.home).at = coalesce(:at::nullable(geo), (c.home).at)
order by distance
