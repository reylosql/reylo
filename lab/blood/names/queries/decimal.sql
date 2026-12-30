select json_build_object('type', fn, 'self', self, 'two words', "two words", '2nd', "2nd", 'naïve', "日本", 'r', r, '_1', json_build_object('fn', fn)) as doc from "type" where id = :id
