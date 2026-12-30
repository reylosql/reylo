select r.id, r.note, json_object('id', r.id, 'note', r.note) as doc
from :r::rows(id integer not null, note text) as r
