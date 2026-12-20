select json_object('items': json_arrayagg(id order by id)) as doc,
       json_array(jsonb_agg_strict(cost), json_agg_strict(note)) as lists
from items where false
