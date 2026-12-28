package com.example.util;

import com.example.model.Status;

/**
 * Utility methods for string manipulation.
 */
public final class StringUtils {
    private StringUtils() {
        // Utility class - prevent instantiation
    }
    
    /**
     * Checks if a string is null or empty.
     * @param str the string to check
     * @return true if null or empty
     */
    public static boolean isEmpty(String str) {
        return str == null || str.isEmpty();
    }
    
    /**
     * Truncates a string to a maximum length.
     * @param str the string to truncate
     * @param maxLength the maximum length
     * @return the truncated string
     */
    public static String truncate(String str, int maxLength) {
        if (isEmpty(str) || str.length() <= maxLength) {
            return str;
        }
        return str.substring(0, maxLength) + "...";
    }
    
    /**
     * Converts a status to a display string.
     * @param status the status
     * @return the display string
     */
    public static String statusToString(Status status) {
        return switch (status) {
            case ACTIVE -> "Active";
            case INACTIVE -> "Inactive";
            case PENDING -> "Pending";
            case DELETED -> "Deleted";
        };
    }
}
