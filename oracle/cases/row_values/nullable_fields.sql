-- A row holding another row is present even if the inner row has NULL fields.
select h, jsonb_build_object('doc', h) as obj
from holders where row(row(h), id) is not null
