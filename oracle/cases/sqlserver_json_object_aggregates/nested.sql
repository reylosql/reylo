select json_object('by_tag':json_objectagg(tag :json_object('cost':cost, 'qty':qty))) as doc,
       (select json_objectagg(a.tag : a.cost) as prices from amounts a for json path) as docs
from amounts
