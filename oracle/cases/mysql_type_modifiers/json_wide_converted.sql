select json_object('u16', convert(u16 using utf8mb4), 'labels', convert(labels using utf8mb4), 'flags', convert(flags using utf8mb4)) as doc
from wide_sets
