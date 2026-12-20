select json_objectagg(tag : jsonb_build_object('cost', cost, 'note', note) - 'note' returning jsonb) as totals,
       json_objectagg(tag : doc::text format json) as docs,
       json_objectagg(tag : cost returning text) as written
from items
