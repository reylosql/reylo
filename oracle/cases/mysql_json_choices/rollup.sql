select tag, if(tag = 'bravo', json_object('t', tag), json_array(tag)) as doc from entries group by tag with rollup
