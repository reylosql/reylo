-- MySQL's spatial columns: each shape, with and without the SRID attribute, which MySQL holds every
-- value of the column to. The prepare describes each as any geometry; the column's definition
-- gives its shape and SRID.
create table places (
  id int primary key,
  loc point not null srid 4326,
  route linestring srid 3857,
  area polygon,
  shape geometry srid 4326,
  anything geometry,
  stops multipoint srid 4326,
  collected geomcollection srid 0
);
