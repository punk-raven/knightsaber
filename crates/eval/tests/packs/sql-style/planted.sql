CREATE TABLE tbl_shipment ( <<< sql-style/name-prefix
    shipment_id int PRIMARY KEY,
    "carrierCode" text NOT NULL, <<< sql-style/name-case
    insured boolean NOT NULL, <<< sql-style/boolean-name
    departure timestamptz, <<< sql-style/time-name
    order text, <<< sql-style/reserved-name
    freight numeric NOT NULL,
    freight_unit text NOT NULL, <<< sql-style/unit-in-column
    stops int CHECK (stops BETWEEN 0 AND 12) <<< sql-style/unnamed-check
);

CREATE TABLE shipment_labels ( <<< sql-style/missing-key
    shipment_id int NOT NULL,
    label text NOT NULL
);

CREATE TABLE shipment_properties ( <<< sql-style/attribute-table
    shipment_id int NOT NULL,
    property_name text NOT NULL,
    property_value text,
    PRIMARY KEY (shipment_id, property_name)
);

CREATE TABLE shipments_north (LIKE tbl_shipment INCLUDING ALL); <<< sql-style/split-table

SELECT AVG(freight) average_freight <<< sql-style/missing-as
FROM tbl_shipment;

select shipment_id from tbl_shipment where freight > 100; <<< sql-style/keyword-case

SELECT id, name FROM carriers; <<< sql-style/vague-column-name

SELECT b.label AS shipment_label
FROM tbl_shipment AS a
JOIN shipment_labels AS b ON b.shipment_id = a.shipment_id; <<< sql-style/unclear-alias

SELECT label, freight <<< sql-style/unqualified-column
FROM tbl_shipment
JOIN shipment_labels ON shipment_labels.shipment_id = tbl_shipment.shipment_id;

SELECT carriers.city AS carrier_city, depots.phone AS depot_phone
FROM carriers, depots <<< sql-style/implicit-join
WHERE carriers.depot_id = depots.depot_id;

SELECT phone AS carrier_phone
FROM carriers
WHERE depot_id IN (
    SELECT depot_id FROM depots WHERE region_id IN ( <<< sql-style/nested-query
        SELECT region_id FROM regions WHERE country_id IN (
            SELECT country_id FROM countries WHERE continent = 'Europe'
        )
    )
);

SELECT phone AS depot_phone
FROM depots
WHERE city = 'Turin' OR city = 'Genoa' OR city = 'Milan' OR city = 'Pavia'; <<< sql-style/repeated-or

SELECT city, COUNT(*) AS depot_count
FROM depots
GROUP BY city
HAVING city <> 'Turin'; <<< sql-style/having-for-where

SELECT city, region_id, COUNT(*) AS depot_count
FROM depots
GROUP BY ALL; <<< sql-style/group-by-all

SELECT NVL(phone, 'none') AS shown_phone FROM depots; <<< sql-style/special-function
