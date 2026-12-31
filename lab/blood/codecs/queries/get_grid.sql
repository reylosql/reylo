select cells, words, docs, json_build_object('cells', cells, 'words', words, 'docs', docs) as doc from grids where id = :id
