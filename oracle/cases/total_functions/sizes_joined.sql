select a.id, pg_column_size(o) as whole from bytes_of a left join bytes_of o on o.id = a.id + 1
