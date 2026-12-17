select json_array(tag, count(*)) as doc from entries group by tag with rollup
