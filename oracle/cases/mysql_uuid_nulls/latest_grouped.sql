select n, bin_to_uuid(max(id)) as id, bin_to_uuid(max(parent)) as parent from sessions group by n
