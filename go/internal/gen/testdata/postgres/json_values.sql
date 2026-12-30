select json_build_object('n', 'NaN'::float8, 'i', '-Infinity'::float8, 'f', 1.5::float8, 'b', '\x00ff5c61'::bytea, 'iv', interval '1 day 2 hours', 'ip', '10.0.0.1'::inet, 'amount', 12.50::numeric, 't', 'Ada'::text) as doc,
       to_json(u.name) as name,
       :label::json('{"type": "string"}') as label
from users u
where u.id = :id
