select json_array(tag = 'echo') as doc from entries group by tag with rollup
