select json_object('u', upper(u16), 'c', convert(plain using utf16)) as doc
from wide_sets
