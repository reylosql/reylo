select json_object('region', any_value(s.region)) as doc, (select rank() over w from regions r window w as (order by max(s.id)) limit 1) as n from sales s where false
