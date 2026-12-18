select json_objectagg(tag : cost) as totals, coalesce(json_objectagg(tag : cost returning jsonb), '{}') as costs
from empty_items
