select array[id]::whole[]::int[] as wholes, ids::whole[]::int8[] as ids, array[id]::oid[]::int8[] as oids,
  array[raw]::doc[]::int[] as docs, array[raw]::docs_of[]::int[] as nested_docs
from readings
