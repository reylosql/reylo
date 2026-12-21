-- Only the immediate fields must be present, not a composite's own attributes.
select h, id, jsonb_build_object('doc', h, 'id', id) as obj
from holders where row(h, id) is not null
