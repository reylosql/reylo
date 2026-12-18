select json_objectagg(tag : cost returning json) as costs from amounts
