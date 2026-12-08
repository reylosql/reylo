select st_srid(loc) as srid, st_geomfromtext('POINT(1 1)', 4326) as made from places
