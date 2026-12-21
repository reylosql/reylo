select pg_try_advisory_xact_lock(length(name)) as by_length, abs(length(name)) as size,
  upper(lower(name)) as folded, md5(md5(name)) as twice
from jobs
