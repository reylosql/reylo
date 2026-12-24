with recursive r(k, doc) as (select 1, json_object('a', 1) union all select k + 1, (select json_array(json(d.v), json(d.v)) from (select r.doc as v) d) from r where k < 4) select doc from r
