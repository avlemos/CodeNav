package com.example.model;

/**
 * Enumeration of possible statuses.
 */
public enum Status {
    /** Status indicating the item is active */
    ACTIVE,
    /** Status indicating the item is inactive */
    INACTIVE,
    /** Status indicating the item is pending */
    PENDING,
    /** Status indicating the item was deleted */
    DELETED;
    
    /**
     * Checks if this status is active.
     * @return true if active
     */
    public boolean isActive() {
        return this == ACTIVE;
    }
}
