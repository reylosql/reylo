select json_object('a', tag, 'n', count(*), 'd', if(count(*) > 1, json_object('g', grouping(tag)), json_object())) as doc from entries group by tag with rollup
