select c.id, c.home, array_agg(c.home) over () as homes, c.embedding <-> :embedding as distance
from customers c, :place::row(at geo) as p
where c.moods && :moods and (c.home).at = coalesce(p.at, (c.home).at)
order by distance
