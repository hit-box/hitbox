Feature: Request Path Cache Key Extractor

  Background:
    Given hitbox with policy
      ```yaml
      Enabled:
        ttl: 10s
      ```

  @extractor @path
  Scenario: Extract path parameters for cache key
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path: "/v1/authors/{author_id}/books/{book_id}"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
      ```
    Then cache key exists
      ```
      author_id: "robert-sheckley"
      book_id: "victim-prime"
      ```

  @extractor @path
  Scenario: Path with no parameters extracts nothing
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path: "v1/authors/robert-sheckley/books/victim-prime"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
      ```
    Then cache key exists
      ```
      
      ```

  @extractor @path @regex
  Scenario: Extract named groups of a path regex for cache key
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path:
          regex: '^/v1/authors/(?P<author_id>[a-z-]+)/books/(?P<book_id>[a-z-]+)$'
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
      ```
    Then cache key exists
      ```
      author_id: "robert-sheckley"
      book_id: "victim-prime"
      ```

  @extractor @path @regex
  Scenario: Group of a path regex that takes no part in the match has no value
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path:
          regex: '^/v1/authors/(?P<author_id>[a-z-]+)/books(?:/(?P<book_id>[a-z-]+))?$'
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then cache key exists
      ```
      author_id: "robert-sheckley"
      book_id: null
      ```

  @extractor @path @regex
  Scenario: Path that does not match the regex extracts nothing
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path:
          regex: '^/v1/authors/(?P<author_id>\d+)/books$'
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then cache key exists
      ```
      
      ```

  @extractor @path @regex
  Scenario: Path regex gives different keys to different paths
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Path:
          regex: '^/v1/authors/(?P<author_id>[a-z-]+)/books$'
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    When execute request
      ```hurl
      GET http://localhost/v1/authors/isaac-asimov/books
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 2 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"
