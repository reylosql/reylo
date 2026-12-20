select json_object('tuple': isnull(json_array(score), '[]'),
                   'object': isnull(json_object('id': id), N'{ }'),
                   'part': isnull(json_query(N'{}', '$.missing'), N'[2]'),
                   'text': coalesce(json_array(id), '[]')) as doc
from posts
