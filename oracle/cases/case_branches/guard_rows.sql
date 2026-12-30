select r.id, r.note, jsonb_build_object('id', r.id, 'note', r.note) as doc
from :r::rows(id int not null, note text) as r
