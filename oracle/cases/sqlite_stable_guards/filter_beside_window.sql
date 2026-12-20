select json_group_array(v) filter (where v is not null) as doc, count(*) over () as n from bb group by g
