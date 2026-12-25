select bin_to_uuid(parent) as parent, sum(count(*)) over () as total from sessions group by bin_to_uuid(parent)
