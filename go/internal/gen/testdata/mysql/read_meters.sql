select count(*) as n, max(id) as last_id, min(id) as first_id, max(room) as room, max(pulses) as pulses, max(total) as total, json_object('last', max(id), 'pulses', max(pulses)) as doc
from meters
where id >= :least
