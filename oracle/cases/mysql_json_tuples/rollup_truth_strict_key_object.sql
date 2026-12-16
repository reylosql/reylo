select json_object('k', tag = 'echo', 't', tag) as doc from entries group by tag, tag = 'echo' with rollup
