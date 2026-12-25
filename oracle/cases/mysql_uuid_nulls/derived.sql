select d.id, d.parent from (select bin_to_uuid(id) as id, bin_to_uuid(parent) as parent from sessions) d
