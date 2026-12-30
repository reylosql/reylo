select r.id, r.x, r.y
from :floats::rows(id int not null, x double not null, y float) r
order by r.id
