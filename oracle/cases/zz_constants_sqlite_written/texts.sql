select json_object('quote', 'a"b\c', 'lines', 'a
b', 'json', '{"a":1}', 'accent', 'é🙂', 'collated', 'x' collate nocase, 'empty', '') as doc
