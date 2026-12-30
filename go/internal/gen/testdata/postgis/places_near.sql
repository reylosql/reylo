select id, name, st_distance(spot::geography, (:at::geometry)::geography) as meters
from places
where st_dwithin(spot::geography, (:at::geometry)::geography, :within)
order by meters
