select json_build_object('name', name, 'secret', secret) as doc from tokens where kind = 'service'
