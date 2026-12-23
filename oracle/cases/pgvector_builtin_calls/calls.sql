select ARRAY[]::real[] as none, '{1,NULL}'::real[] as literal, ARRAY[score, 1]::real[] as scores,
  embedding::real[] as numbers, abs(length(name)) as size, md5(md5(name)) as twice,
  pg_try_advisory_xact_lock(hashtextextended(name, 0)) as locked
from items
