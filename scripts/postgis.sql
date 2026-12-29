-- PostGIS test data (#723). Loaded into a PostGIS server, not the main Postgres one,
-- since PostGIS isn't in the pgvector image the other Postgres tests use.
CREATE EXTENSION IF NOT EXISTS postgis;

DROP TABLE IF EXISTS postgis_types;
CREATE TABLE postgis_types (
    id INTEGER PRIMARY KEY,
    geom geometry,
    geom_srid geometry(Point, 4326),
    geog geography
);

INSERT INTO postgis_types VALUES
    (1, 'POINT(1 2)', 'SRID=4326;POINT(8.54 47.37)', 'SRID=4326;POINT(-0.12 51.5)'),
    (2, 'POLYGON((0 0, 4 0, 4 4, 0 4, 0 0), (1 1, 2 1, 2 2, 1 2, 1 1))', 'SRID=4326;POINT(-122.4 37.8)', 'POLYGON((0 0, 1 0, 1 1, 0 1, 0 0))'),
    (3, 'LINESTRING(0 0, 1 1, 2 0)', 'SRID=4326;POINT(0 0)', 'SRID=4326;LINESTRING(0 0, 1 1)'),
    (4, NULL, NULL, NULL);
